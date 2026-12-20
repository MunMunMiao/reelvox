//! [`SpringboardState`]: layout metrics, drag/resize sessions, and the virtual-clock ticker.

use std::collections::HashMap;

use gpui_kit::{App, Bounds, Context, Entity, Pixels, Point, Size, Task, px, size};
use rv_core::{
    CanvasResizeMode, CanvasSizePx, GRID_COLS, GRID_GAP_PX, GRID_ROWS, GridRect,
    INTERVAL_SPRINGBOARD_TICK_MS, MAX_SCROLL_GRID_COLS, MAX_SCROLL_GRID_ROWS, MIN_STAGE_HEIGHT,
    MIN_STAGE_WIDTH, ResizeDir, StageTrackLayout, stage_cell_metrics,
};

use rv_ui_kit::motion;

use super::intent::{
    DragIntentState, IntentInput, PointerKinematics, TearIntent, VisualRect, evaluate,
};
use super::model::{
    ConstraintsResolver, SpringboardConfig, SpringboardEvent, SpringboardItem, SpringboardTabMeta,
};
use super::solver;

/// Pointer travel before a whole item drag starts.
const DRAG_ACTIVATION_PX: f32 = 4.0;
/// Pointer travel before a tab tear-off starts.
const TAB_TEAR_THRESHOLD_PX: f32 = 8.0;

fn bounds_for_mode(scaling_mode: CanvasResizeMode) -> (u16, u16) {
    match scaling_mode {
        CanvasResizeMode::FollowNoOverflow => (GRID_COLS, GRID_ROWS),
        CanvasResizeMode::FixedScroll => (MAX_SCROLL_GRID_COLS, MAX_SCROLL_GRID_ROWS),
    }
}

#[derive(Debug, Clone)]
enum DragKind {
    MoveItem {
        active_id: String,
        original_rect: GridRect,
        source_tab_ids: Vec<String>,
    },
    TearOffTab {
        group_id: String,
        tab_id: String,
        new_item_id: String,
        default_span: (u16, u16),
        pointer_cell: (i32, i32),
    },
}

#[derive(Debug)]
struct ActiveDrag {
    kind: DragKind,
    rest_items: Vec<SpringboardItem>,
    start_pointer: Point<Pixels>,
    current_pointer: Point<Pixels>,
    start_visual: VisualRect,
    start_visual_pointer: (f32, f32),
    kinematics: PointerKinematics,
    dragged: bool,
    desired_rect: GridRect,
    intent: DragIntentState,
}

#[derive(Debug)]
struct ActiveResize {
    active_id: String,
    dir: ResizeDir,
    rest_items: Vec<SpringboardItem>,
    start_pointer: Point<Pixels>,
    last_delta_cells: (i32, i32),
    preview_items: Option<Vec<SpringboardItem>>,
}

/// Merge HUD state read by the renderer.
#[derive(Debug, Clone, PartialEq)]
pub struct MergeHud {
    /// Item the pointer would merge into.
    pub target_id: String,
    /// `0.0..=1.0` dwell progress.
    pub progress: f32,
    /// Locked (release merges).
    pub locked: bool,
    /// Locked on the first frame by a tab-bar hit.
    pub instant: bool,
}

/// Layout, interaction, and motion state for one [`super::Springboard`].
pub struct SpringboardState {
    config: SpringboardConfig,
    constraints: ConstraintsResolver,
    items: Vec<SpringboardItem>,
    tabs: HashMap<String, SpringboardTabMeta>,
    stage_bounds: Bounds<Pixels>,
    live_stage_px: CanvasSizePx,
    min_stage_px: CanvasSizePx,
    track_layout: StageTrackLayout,
    selected_item_id: Option<String>,
    tab_body_sizes: HashMap<String, Size<Pixels>>,
    visual_rects: HashMap<String, VisualRect>,
    active_drag: Option<ActiveDrag>,
    active_resize: Option<ActiveResize>,
    elapsed_ms: f64,
    tear_counter: u64,
    viewport_epoch: u64,
    tick_task: Option<Task<()>>,
}

impl std::fmt::Debug for SpringboardState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SpringboardState")
            .field("items", &self.items.len())
            .field("live_stage_px", &self.live_stage_px)
            .field("config", &self.config)
            .field("active_drag", &self.active_drag.is_some())
            .field("active_resize", &self.active_resize.is_some())
            .finish_non_exhaustive()
    }
}

impl SpringboardState {
    /// Creates an empty state with `config` and `constraints`.
    pub fn new(config: SpringboardConfig, constraints: ConstraintsResolver) -> Self {
        let stage_bounds = Bounds {
            origin: Point::new(px(0.), px(0.)),
            size: size(px(MIN_STAGE_WIDTH as f32), px(MIN_STAGE_HEIGHT as f32)),
        };
        let mut state = Self {
            config,
            constraints,
            items: Vec::new(),
            tabs: HashMap::new(),
            stage_bounds,
            live_stage_px: CanvasSizePx {
                width: MIN_STAGE_WIDTH,
                height: MIN_STAGE_HEIGHT,
            },
            min_stage_px: CanvasSizePx {
                width: MIN_STAGE_WIDTH,
                height: MIN_STAGE_HEIGHT,
            },
            track_layout: StageTrackLayout::uniform(CanvasSizePx {
                width: MIN_STAGE_WIDTH,
                height: MIN_STAGE_HEIGHT,
            }),
            selected_item_id: None,
            tab_body_sizes: HashMap::new(),
            visual_rects: HashMap::new(),
            active_drag: None,
            active_resize: None,
            elapsed_ms: 0.0,
            tear_counter: 0,
            viewport_epoch: 0,
            tick_task: None,
        };
        state.recompute();
        state
    }

    /// Allocates a deterministic item id for a torn-off tab.
    pub fn allocate_item_id(&mut self) -> String {
        self.tear_counter = self.tear_counter.saturating_add(1);
        format!("springboard-tear-{}", self.tear_counter)
    }

    /// Full synchronisation from the host.
    pub fn sync(
        &mut self,
        items: Vec<SpringboardItem>,
        tabs: HashMap<String, SpringboardTabMeta>,
        config: SpringboardConfig,
        constraints: ConstraintsResolver,
        cx: &mut Context<Self>,
    ) {
        self.config = config;
        self.constraints = constraints;
        self.tabs = tabs;
        self.replace_items(items);
        self.recompute();
        self.prune_selection();
        cx.notify();
    }

    /// Synchronises just the item list (the common per-frame path).
    pub fn sync_items(&mut self, items: Vec<SpringboardItem>, cx: &mut Context<Self>) {
        if self.items == items {
            return;
        }
        self.replace_items(items);
        self.recompute();
        self.prune_selection();
        cx.notify();
    }

    /// Updates the configuration.
    pub fn set_config(&mut self, config: SpringboardConfig, cx: &mut Context<Self>) {
        if self.config == config {
            return;
        }
        if !config.editing {
            self.active_drag = None;
            self.active_resize = None;
            self.tick_task = None;
        }
        self.config = config;
        self.recompute();
        cx.notify();
    }

    /// Toggles edit mode; leaving edit mode cancels any in-flight interaction.
    pub fn set_editing(&mut self, editing: bool, cx: &mut Context<Self>) {
        let mut config = self.config;
        config.editing = editing;
        self.set_config(config, cx);
    }

    fn replace_items(&mut self, items: Vec<SpringboardItem>) {
        self.items = items;
    }

    fn prune_selection(&mut self) {
        if let Some(selected) = &self.selected_item_id
            && !self.items.iter().any(|item| item.id() == selected)
        {
            self.selected_item_id = None;
        }
    }

    fn recompute(&mut self) {
        let min_stage =
            solver::compute_min_stage(&self.items, self.config.scaling_mode, &self.constraints);
        self.min_stage_px = CanvasSizePx {
            width: min_stage.width.max(MIN_STAGE_WIDTH),
            height: min_stage.height.max(MIN_STAGE_HEIGHT),
        };
        let avail_w = f32::from(self.stage_bounds.size.width).floor() as i32;
        let avail_h = f32::from(self.stage_bounds.size.height).floor() as i32;
        let next_stage = match self.config.scaling_mode {
            CanvasResizeMode::FollowNoOverflow => CanvasSizePx {
                width: avail_w.max(self.min_stage_px.width),
                height: avail_h.max(self.min_stage_px.height),
            },
            CanvasResizeMode::FixedScroll => {
                let fixed = self.config.fixed_canvas_size.unwrap_or(CanvasSizePx {
                    width: MIN_STAGE_WIDTH,
                    height: MIN_STAGE_HEIGHT,
                });
                CanvasSizePx {
                    width: fixed.width.max(MIN_STAGE_WIDTH),
                    height: fixed.height.max(MIN_STAGE_HEIGHT),
                }
            }
        };
        if next_stage != self.live_stage_px {
            self.live_stage_px = next_stage;
            self.viewport_epoch = self.viewport_epoch.saturating_add(1);
        }
        self.track_layout = solver::solve_tracks(
            &self.items,
            self.config.scaling_mode,
            self.live_stage_px,
            &self.constraints,
        );
        self.refresh_tab_body_sizes();
    }

    fn refresh_tab_body_sizes(&mut self) {
        self.tab_body_sizes.clear();
        for item in &self.items {
            let (_, _, w, h) = self.track_layout.rect_pixel_bounds(item.rect());
            let body_h = if item.is_group() {
                (h - rv_core::GROUP_HEADER_HEIGHT_PX as f32).max(1.0)
            } else {
                h.max(1.0)
            };
            for tab_id in item.tab_ids() {
                self.tab_body_sizes
                    .insert(tab_id.clone(), size(px(w.max(1.0)), px(body_h)));
            }
        }
    }

    /// Records the stage's window-space bounds without notifying observers.
    ///
    /// Used when syncing bounds inline inside the host's `render()` pass so updating
    /// metrics for the current frame does not schedule a redundant follow-up render.
    pub fn note_stage_bounds_quiet(&mut self, bounds: Bounds<Pixels>) -> bool {
        if self.stage_bounds == bounds {
            return false;
        }
        self.stage_bounds = bounds;
        self.recompute();
        true
    }

    /// Records the stage's window-space bounds.
    pub fn note_stage_bounds(&mut self, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        if self.note_stage_bounds_quiet(bounds) {
            cx.notify();
        }
    }

    /// Whether the live stage exceeds the available viewport bounds and therefore needs
    /// temporary scrolling (e.g. when the user shrinks the window below `min_stage_px`).
    pub fn overflows_viewport(&self) -> bool {
        let avail_w = f32::from(self.stage_bounds.size.width).floor() as i32;
        let avail_h = f32::from(self.stage_bounds.size.height).floor() as i32;
        self.live_stage_px.width > avail_w || self.live_stage_px.height > avail_h
    }

    /// Current committed items.
    pub fn items(&self) -> &[SpringboardItem] {
        &self.items
    }

    /// Tab metadata currently known.
    pub fn tabs(&self) -> &HashMap<String, SpringboardTabMeta> {
        &self.tabs
    }

    /// Current configuration.
    pub const fn config(&self) -> SpringboardConfig {
        self.config
    }

    /// Resting track layout (ignores any drag preview).
    pub fn track_layout(&self) -> &StageTrackLayout {
        &self.track_layout
    }

    /// Track layout for the visible layout (preview while dragging).
    pub fn live_track_layout(&self) -> StageTrackLayout {
        match self.preview_items() {
            Some(items) => solver::solve_tracks(
                items,
                self.config.scaling_mode,
                self.live_stage_px,
                &self.constraints,
            ),
            None => self.track_layout.clone(),
        }
    }

    /// Items currently displayed.
    pub fn live_items(&self) -> &[SpringboardItem] {
        self.preview_items().unwrap_or(&self.items)
    }

    /// Pixel body size for `tab_id`.
    pub fn tab_body_size(&self, tab_id: &str) -> Option<Size<Pixels>> {
        self.tab_body_sizes.get(tab_id).copied()
    }

    /// Currently selected item.
    pub fn selected_item_id(&self) -> Option<&str> {
        self.selected_item_id.as_deref()
    }

    /// Selects an item, notifying only on change.
    pub fn set_selected_item(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if self.selected_item_id != id {
            self.selected_item_id = id;
            cx.notify();
        }
    }

    /// Whether a drag or resize is running.
    pub fn active_interaction(&self) -> bool {
        self.active_drag.is_some() || self.active_resize.is_some()
    }

    /// Live stage pixels.
    pub fn live_stage_px(&self) -> CanvasSizePx {
        self.live_stage_px
    }

    /// Minimum stage pixels.
    pub fn min_stage_px(&self) -> CanvasSizePx {
        self.min_stage_px
    }

    /// Engine time in milliseconds (virtual-clock accumulated).
    pub fn elapsed_ms(&self) -> f64 {
        self.elapsed_ms
    }

    /// Bumped whenever the stage pixel dimensions change so window resizes snap
    /// synchronously instead of lagging behind the OS window border on a spring.
    pub fn viewport_epoch(&self) -> u64 {
        self.viewport_epoch
    }

    /// Current merge HUD state, if a merge is charging or locked.
    pub fn merge_hud(&self) -> Option<MergeHud> {
        let drag = self.active_drag.as_ref()?;
        let dwell = drag.intent.dwell.as_ref()?;
        let target_id = dwell.target_id.clone();
        let progress = dwell.progress(self.elapsed_ms, self.config.merge_dwell_ms);
        Some(MergeHud {
            locked: drag.intent.merge_target_id.as_deref() == Some(target_id.as_str())
                || progress >= 1.0,
            target_id,
            progress,
            instant: dwell.instant,
        })
    }

    /// Id of the item currently rendered as a lifted card, if any.
    pub fn lifted_item_id(&self) -> Option<&str> {
        let drag = self.active_drag.as_ref()?;
        if !drag.dragged {
            return None;
        }
        match &drag.kind {
            DragKind::MoveItem { active_id, .. } => Some(active_id),
            DragKind::TearOffTab { .. } => None,
        }
    }

    /// Tab currently rendered as a tear-off ghost, if any.
    pub fn tear_off_tab(&self) -> Option<&str> {
        let drag = self.active_drag.as_ref()?;
        if !drag.dragged {
            return None;
        }
        match &drag.kind {
            DragKind::TearOffTab { tab_id, .. } => Some(tab_id),
            DragKind::MoveItem { .. } => None,
        }
    }

    /// Id of the item whose committed landing the drop slot previews.
    pub fn active_preview_item_id(&self) -> Option<&str> {
        let drag = self.active_drag.as_ref()?;
        if !drag.dragged || drag.intent.preview_items.is_empty() {
            return None;
        }
        match &drag.kind {
            DragKind::MoveItem { active_id, .. } => Some(active_id),
            DragKind::TearOffTab { new_item_id, .. } => Some(new_item_id),
        }
    }

    /// Visual rectangle the lifted card is drawn at.
    pub fn lifted_rect(&self) -> Option<VisualRect> {
        let drag = self.active_drag.as_ref()?;
        if !drag.dragged {
            return None;
        }
        match &drag.kind {
            DragKind::MoveItem { .. } => {
                let dx = drag.kinematics.x - drag.start_visual_pointer.0;
                let dy = drag.kinematics.y - drag.start_visual_pointer.1;
                Some(VisualRect {
                    x: drag.start_visual.x + dx,
                    y: drag.start_visual.y + dy,
                    w: drag.start_visual.w,
                    h: drag.start_visual.h,
                })
            }
            DragKind::TearOffTab {
                new_item_id,
                default_span,
                ..
            } => {
                let span = drag
                    .intent
                    .preview_items
                    .iter()
                    .find(|item| item.id() == new_item_id)
                    .map_or(*default_span, |item| item.rect().span());
                let (_, _, w, h) = self.track_layout.rect_pixel_bounds(GridRect::new(
                    0,
                    0,
                    span.0.max(1),
                    span.1.max(1),
                ));
                Some(VisualRect {
                    x: drag.kinematics.x - w * 0.5,
                    y: drag.kinematics.y - h * 0.5,
                    w,
                    h,
                })
            }
        }
    }

    /// Stores the current-frame visual rectangle for `id`.
    pub fn record_visual_rect(&mut self, id: impl Into<String>, rect: VisualRect) {
        self.visual_rects.insert(id.into(), rect);
    }

    /// Visual rectangle of `item` in the resting layout.
    pub fn resting_visual_rect(&self, item: &SpringboardItem) -> VisualRect {
        self.visual_rect_for(item.rect())
    }

    fn visual_rect_for(&self, rect: GridRect) -> VisualRect {
        let (x, y, w, h) = self.track_layout.rect_pixel_bounds(rect);
        VisualRect {
            x: if self.config.rtl {
                self.live_stage_px.width as f32 - x - w
            } else {
                x
            },
            y,
            w,
            h,
        }
    }

    fn stage_local_point(&self, pointer: Point<Pixels>) -> (f32, f32) {
        let x = f32::from(pointer.x) - f32::from(self.stage_bounds.origin.x);
        let y = f32::from(pointer.y) - f32::from(self.stage_bounds.origin.y);
        (x, y)
    }

    fn visual_point(&self, pointer: Point<Pixels>) -> (f32, f32) {
        // GPUI pointer coordinates and `VisualRect` (`.left(px(rect.x))`) both use
        // physical stage-local space (`0` = physical left) in both LTR and RTL.
        self.stage_local_point(pointer)
    }

    fn logical_point(&self, pointer: Point<Pixels>) -> (f32, f32) {
        let (raw_x, y) = self.stage_local_point(pointer);
        let x = if self.config.rtl {
            self.live_stage_px.width as f32 - raw_x
        } else {
            raw_x
        };
        (x, y)
    }

    /// Starts moving an existing tile or group.
    pub fn start_item_drag(
        &mut self,
        item_id: &str,
        pointer: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.items.iter().find(|item| item.id() == item_id).cloned() else {
            return;
        };
        self.active_resize = None;
        self.selected_item_id = Some(item_id.to_owned());
        let start_visual = self.visual_rect_for(item.rect());
        let visual_pointer = self.visual_point(pointer);
        let mut kinematics = PointerKinematics {
            x: visual_pointer.0,
            y: visual_pointer.1,
            ..PointerKinematics::default()
        };
        kinematics.last_move_ms = self.elapsed_ms;
        self.active_drag = Some(ActiveDrag {
            kind: DragKind::MoveItem {
                active_id: item_id.to_owned(),
                original_rect: item.rect(),
                source_tab_ids: item.tab_ids().to_vec(),
            },
            rest_items: self.items.clone(),
            start_pointer: pointer,
            current_pointer: pointer,
            start_visual,
            start_visual_pointer: visual_pointer,
            kinematics,
            dragged: false,
            desired_rect: item.rect(),
            intent: DragIntentState::default(),
        });
        self.ensure_ticker(cx);
        cx.notify();
    }

    /// Starts tearing a tab out of a group.
    pub fn start_tab_tear_drag(
        &mut self,
        group_id: &str,
        tab_id: &str,
        new_item_id: &str,
        default_span: (u16, u16),
        pointer: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(group) = self
            .items
            .iter()
            .find(|item| item.id() == group_id)
            .cloned()
        else {
            return;
        };
        self.active_resize = None;
        self.selected_item_id = Some(group_id.to_owned());
        let start_visual = self.visual_rect_for(group.rect());
        let visual_pointer = self.visual_point(pointer);
        let logical_pointer = self.logical_point(pointer);
        let (max_cols, max_rows) = bounds_for_mode(self.config.scaling_mode);
        let (raw_col, raw_row) = self.track_layout.cell_at_point(logical_pointer);
        let pointer_cell = (
            raw_col.clamp(0, i32::from(max_cols.saturating_sub(1))),
            raw_row.clamp(0, i32::from(max_rows.saturating_sub(1))),
        );
        let mut kinematics = PointerKinematics {
            x: visual_pointer.0,
            y: visual_pointer.1,
            ..PointerKinematics::default()
        };
        kinematics.last_move_ms = self.elapsed_ms;
        self.active_drag = Some(ActiveDrag {
            kind: DragKind::TearOffTab {
                group_id: group_id.to_owned(),
                tab_id: tab_id.to_owned(),
                new_item_id: new_item_id.to_owned(),
                default_span,
                pointer_cell,
            },
            rest_items: self.items.clone(),
            start_pointer: pointer,
            current_pointer: pointer,
            start_visual,
            start_visual_pointer: visual_pointer,
            kinematics,
            dragged: false,
            desired_rect: group.rect(),
            intent: DragIntentState::default(),
        });
        self.ensure_ticker(cx);
        cx.notify();
    }

    /// Starts resizing an item from one of its eight handles.
    pub fn start_resize(
        &mut self,
        item_id: &str,
        dir: ResizeDir,
        pointer: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if !self.items.iter().any(|item| item.id() == item_id) {
            return;
        }
        self.active_drag = None;
        self.tick_task = None;
        self.selected_item_id = Some(item_id.to_owned());
        self.active_resize = Some(ActiveResize {
            active_id: item_id.to_owned(),
            dir,
            rest_items: self.items.clone(),
            start_pointer: pointer,
            last_delta_cells: (0, 0),
            preview_items: None,
        });
        cx.notify();
    }

    /// Routes a pointer move to the active drag/resize.
    pub fn route_pointer_move(state: &Entity<Self>, position: Point<Pixels>, cx: &mut App) -> bool {
        if !state.read(cx).active_interaction() {
            return false;
        }
        state.update(cx, |this, cx| this.handle_pointer_move(position, cx));
        true
    }

    fn handle_pointer_move(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if self.active_resize.is_some() {
            self.handle_resize_pointer(position, cx);
            return;
        }
        let elapsed_ms = self.elapsed_ms;
        let visual = self.visual_point(position);
        let logical = self.logical_point(position);
        let live_stage_px = self.live_stage_px;
        let scaling_mode = self.config.scaling_mode;
        let rtl = self.config.rtl;
        let (cell_w, cell_h) = stage_cell_metrics(live_stage_px);
        let step_x = (cell_w + GRID_GAP_PX as f32).max(1.0);
        let step_y = (cell_h + GRID_GAP_PX as f32).max(1.0);
        let (max_cols, max_rows) = bounds_for_mode(scaling_mode);
        let track_layout = &self.track_layout;
        let Some(drag) = self.active_drag.as_mut() else {
            return;
        };
        drag.current_pointer = position;
        drag.kinematics.on_move(visual.0, visual.1, elapsed_ms);
        let dx = f32::from(position.x) - f32::from(drag.start_pointer.x);
        let dy = f32::from(position.y) - f32::from(drag.start_pointer.y);
        let distance = dx.hypot(dy);
        let threshold = match drag.kind {
            DragKind::MoveItem { .. } => DRAG_ACTIVATION_PX,
            DragKind::TearOffTab { .. } => TAB_TEAR_THRESHOLD_PX,
        };
        if !drag.dragged && distance < threshold {
            return;
        }
        drag.dragged = true;

        drag.desired_rect = match &mut drag.kind {
            DragKind::MoveItem { original_rect, .. } => {
                let mut d_cols = (dx / step_x).round() as i32;
                if rtl {
                    d_cols = -d_cols;
                }
                let d_rows = (dy / step_y).round() as i32;
                let col = (i32::from(original_rect.col) + d_cols)
                    .clamp(0, i32::from(max_cols - original_rect.col_span));
                let row = (i32::from(original_rect.row) + d_rows)
                    .clamp(0, i32::from(max_rows - original_rect.row_span));
                GridRect::new(
                    col as u16,
                    row as u16,
                    original_rect.col_span,
                    original_rect.row_span,
                )
            }
            DragKind::TearOffTab {
                default_span,
                pointer_cell,
                ..
            } => {
                let (col, row) = track_layout.cell_at_point((logical.0, logical.1));
                let ptr_col = col.clamp(0, i32::from(max_cols.saturating_sub(1)));
                let ptr_row = row.clamp(0, i32::from(max_rows.saturating_sub(1)));
                *pointer_cell = (ptr_col, ptr_row);
                let span_w = default_span.0.max(1).min(max_cols);
                let span_h = default_span.1.max(1).min(max_rows);
                GridRect::new(
                    (ptr_col - i32::from(span_w) / 2).clamp(0, i32::from(max_cols - span_w)) as u16,
                    (ptr_row - i32::from(span_h) / 2).clamp(0, i32::from(max_rows - span_h)) as u16,
                    span_w,
                    span_h,
                )
            }
        };
        self.evaluate_active_drag();
        cx.notify();
    }

    fn handle_resize_pointer(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let (cell_w, cell_h) = stage_cell_metrics(self.live_stage_px);
        let step_x = (cell_w + GRID_GAP_PX as f32).max(1.0);
        let step_y = (cell_h + GRID_GAP_PX as f32).max(1.0);
        let rtl = self.config.rtl;
        let Some(resize) = self.active_resize.as_mut() else {
            return;
        };
        let mut dx_px = f32::from(position.x) - f32::from(resize.start_pointer.x);
        if rtl {
            dx_px = -dx_px;
        }
        let dy_px = f32::from(position.y) - f32::from(resize.start_pointer.y);
        let delta = (
            (dx_px / step_x).round() as i32,
            (dy_px / step_y).round() as i32,
        );
        if delta == resize.last_delta_cells && resize.preview_items.is_some() {
            return;
        }
        resize.last_delta_cells = delta;
        if let Some(solved) = solver::solve_resize(
            &resize.rest_items,
            &resize.active_id,
            resize.dir,
            delta,
            self.config.scaling_mode,
            self.live_stage_px,
            &self.constraints,
        ) {
            resize.preview_items = Some(solved);
            cx.notify();
        }
    }

    fn evaluate_active_drag(&mut self) -> bool {
        let now = self.elapsed_ms;
        let config = self.config;
        let stage_px = self.live_stage_px;
        let constraints = self.constraints.clone();
        let Some(drag) = self.active_drag.as_mut() else {
            return false;
        };
        drag.kinematics
            .decay(now, INTERVAL_SPRINGBOARD_TICK_MS as f64 / 1000.0);
        let (active_id, source_tab_ids, tear) = match &drag.kind {
            DragKind::MoveItem {
                active_id,
                source_tab_ids,
                ..
            } => (active_id.as_str(), source_tab_ids.clone(), None),
            DragKind::TearOffTab {
                group_id,
                tab_id,
                new_item_id,
                default_span,
                pointer_cell,
            } => (
                group_id.as_str(),
                vec![tab_id.clone()],
                Some(TearIntent {
                    group_id,
                    tab_id,
                    new_item_id,
                    default_span: *default_span,
                    pointer_cell: *pointer_cell,
                }),
            ),
        };
        let input = IntentInput {
            now_ms: now,
            pointer: (drag.kinematics.x, drag.kinematics.y),
            velocity: (drag.kinematics.vx, drag.kinematics.vy),
            rest_items: &drag.rest_items,
            active_id,
            source_tab_ids: &source_tab_ids,
            tear,
            desired_rect: drag.desired_rect,
            visual_rects: &self.visual_rects,
            config: &config,
            stage_px,
            constraints: &constraints,
        };
        let changed = evaluate(&mut drag.intent, &input);
        changed || drag.intent.dwell.is_some()
    }

    fn preview_items(&self) -> Option<&[SpringboardItem]> {
        if let Some(drag) = &self.active_drag
            && !drag.intent.preview_items.is_empty()
        {
            return Some(&drag.intent.preview_items);
        }
        if let Some(resize) = &self.active_resize
            && let Some(preview) = &resize.preview_items
        {
            return Some(preview);
        }
        None
    }

    fn ensure_ticker(&mut self, cx: &mut Context<Self>) {
        if self.tick_task.is_some() {
            return;
        }
        self.tick_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(motion::dur_springboard_tick())
                    .await;
                let keep_going = this.update(cx, |state, cx| state.tick(cx)).unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    fn tick(&mut self, cx: &mut Context<Self>) -> bool {
        self.elapsed_ms += INTERVAL_SPRINGBOARD_TICK_MS as f64;
        if self.active_drag.is_some() {
            let changed = self.evaluate_active_drag();
            if changed {
                cx.notify();
            }
        }
        self.active_interaction()
    }

    /// Ends the current interaction, returning the layout to commit.
    pub fn finish_interaction(&mut self, cx: &mut Context<Self>) -> Option<SpringboardEvent> {
        self.tick_task = None;
        if let Some(drag) = self.active_drag.take() {
            cx.notify();
            if !drag.dragged {
                return None;
            }
            let committed = match &drag.intent.merge_target_id {
                Some(target_id) => {
                    let source_tab_ids: Vec<String> = match &drag.kind {
                        DragKind::MoveItem { source_tab_ids, .. } => source_tab_ids.clone(),
                        DragKind::TearOffTab { tab_id, .. } => vec![tab_id.clone()],
                    };
                    solver::merge_items(
                        &drag.rest_items,
                        &source_tab_ids,
                        target_id,
                        self.config.scaling_mode,
                        self.live_stage_px,
                        &self.constraints,
                    )
                }
                None => {
                    (!drag.intent.preview_items.is_empty()).then_some(drag.intent.preview_items)
                }
            };
            return committed.map(SpringboardEvent::CommitItems);
        }
        let resize = self.active_resize.take()?;
        cx.notify();
        resize.preview_items.map(SpringboardEvent::CommitItems)
    }

    /// Cancels any interaction with zero leaked preview state.
    pub fn cancel_interaction(state: &Entity<Self>, cx: &mut App) {
        state.update(cx, |this, cx| {
            this.tick_task = None;
            let had_interaction =
                this.active_drag.take().is_some() || this.active_resize.take().is_some();
            if had_interaction {
                cx.notify();
            }
        });
    }

    /// Arrow-key move (or Shift+Arrow resize) of the selected item.
    pub fn nudge_or_resize_selected(
        &self,
        dx: i32,
        dy: i32,
        shift: bool,
    ) -> Option<Vec<SpringboardItem>> {
        let active_id = self
            .selected_item_id
            .clone()
            .or_else(|| self.items.first().map(|item| item.id().to_owned()))?;
        let d_cols = if self.config.rtl { -dx } else { dx };
        if shift {
            let dir = if d_cols != 0 {
                ResizeDir::E
            } else {
                ResizeDir::S
            };
            return solver::solve_resize(
                &self.items,
                &active_id,
                dir,
                (d_cols, dy),
                self.config.scaling_mode,
                self.live_stage_px,
                &self.constraints,
            );
        }
        let current = self
            .items
            .iter()
            .find(|item| item.id() == active_id)?
            .rect();
        let (max_cols, max_rows) = bounds_for_mode(self.config.scaling_mode);
        let col =
            (i32::from(current.col) + d_cols).clamp(0, i32::from(max_cols - current.col_span));
        let row = (i32::from(current.row) + dy).clamp(0, i32::from(max_rows - current.row_span));
        solver::solve_dodge_nearest(
            &self.items,
            &active_id,
            GridRect::new(col as u16, row as u16, current.col_span, current.row_span),
            self.config.scaling_mode,
            self.live_stage_px,
            &self.constraints,
        )
    }

    /// Auto-places a newly opened tab.
    pub fn auto_place(
        &self,
        new_item_id: &str,
        tab_id: &str,
        preferred_span: (u16, u16),
    ) -> Option<Vec<SpringboardItem>> {
        solver::auto_place(
            &self.items,
            new_item_id,
            tab_id,
            preferred_span,
            self.config.scaling_mode,
            self.live_stage_px,
            &self.constraints,
        )
    }
}
