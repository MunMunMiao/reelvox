//! Thin `rv-ui` adapter over [`rv_components::springboard::SpringboardState`].
//!
//! All grid geometry, comfort-capped tracks, drag/resize/tear-off sessions, and spring motion
//! live in `rv-ui-kit`. This slice keeps only what the host still needs: the shared viewport
//! handle, the cached window-floor metrics, the pane-size lookup used by `PluginHost`, and the
//! selection/active-interaction mirrors that `app.rs` reads without an [`App`].

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui_kit::{
    App, AppContext as _, Bounds, Context, Entity, Pixels, Point, SharedString, Size, Subscription,
    px, size,
};
use rv_components::springboard::{
    self, ConstraintsResolver, SpringboardConfig, SpringboardEvent, SpringboardItem,
    SpringboardState, SpringboardTabMeta, TileConstraints,
};
use rv_core::{
    CanvasItem, CanvasResizeMode, CanvasSizePx, MIN_STAGE_HEIGHT, MIN_STAGE_WIDTH,
    MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, TOP_BAR_HEIGHT, TabRecord, WorkspaceState,
};

use crate::plugins::{PluginEntryMap, PluginRegistry};
use crate::state::WorkbenchState;

const FALLBACK_MIN_BLOCK_PX: (i32, i32) = (120, 80);
pub(crate) const FALLBACK_VIEWPORT_SIZE: Size<Pixels> = size(px(1280.), px(820.));

/// Thread-safe window viewport dimensions updated across resize events.
pub(crate) type SharedViewport = Arc<Mutex<Size<Pixels>>>;

pub(crate) fn plugin_min_size_in_map(
    entries: &PluginEntryMap,
    plugin_id: &str,
    span: (u16, u16),
) -> (i32, i32) {
    let Some(entry) = entries.get(plugin_id) else {
        return FALLBACK_MIN_BLOCK_PX;
    };
    let min_px = entry.min_size_for_span(span);
    (
        (f32::from(min_px.width).ceil() as i32).max(1),
        (f32::from(min_px.height).ceil() as i32).max(1),
    )
}

pub(crate) fn compute_min_window_px(
    min_stage_px: CanvasSizePx,
    resize_mode: CanvasResizeMode,
    in_window_menu_height: f32,
) -> (f32, f32) {
    let chrome_h =
        TOP_BAR_HEIGHT as f32 + crate::layout::STATUS_FOOTER_HEIGHT_PX + in_window_menu_height;
    let base_min_h =
        MIN_WINDOW_HEIGHT as f32 + crate::layout::STATUS_FOOTER_HEIGHT_PX + in_window_menu_height;
    match resize_mode {
        CanvasResizeMode::FollowNoOverflow => (
            (min_stage_px.width as f32).max(MIN_WINDOW_WIDTH as f32),
            (min_stage_px.height as f32 + chrome_h).max(base_min_h),
        ),
        CanvasResizeMode::FixedScroll => (MIN_WINDOW_WIDTH as f32, base_min_h),
    }
}

fn stage_bounds_for(vp_size: Size<Pixels>, in_window_menu_height: f32) -> Bounds<Pixels> {
    let stage_top = TOP_BAR_HEIGHT as f32 + in_window_menu_height;
    let footer_h = crate::layout::STATUS_FOOTER_HEIGHT_PX;
    Bounds {
        origin: Point::new(px(0.), px(stage_top)),
        size: size(
            px(f32::from(vp_size.width).max(1.0)),
            px((f32::from(vp_size.height) - stage_top - footer_h).max(1.0)),
        ),
    }
}

fn config_for(workspace: &WorkspaceState, rtl: bool, editing: bool) -> SpringboardConfig {
    SpringboardConfig {
        scaling_mode: workspace.resize_mode,
        fixed_canvas_size: workspace.fixed_canvas_size,
        rtl,
        editing,
        ..SpringboardConfig::default()
    }
}

fn constraints_for_tabs(
    tabs: &BTreeMap<String, TabRecord>,
    entries: &PluginEntryMap,
) -> ConstraintsResolver {
    let tab_plugins: HashMap<String, String> = tabs
        .iter()
        .map(|(id, tab)| (id.clone(), tab.plugin.clone()))
        .collect();
    let entries = entries.clone();
    Rc::new(move |tab_id: &str, span: (u16, u16)| {
        let plugin = tab_plugins.get(tab_id).map_or(tab_id, String::as_str);
        plugin_size_bounds_in_map(&entries, plugin, span)
    })
}

fn plugin_size_bounds_in_map(
    entries: &PluginEntryMap,
    plugin_id: &str,
    span: (u16, u16),
) -> TileConstraints {
    let Some(entry) = entries.get(plugin_id) else {
        return TileConstraints {
            min_w: FALLBACK_MIN_BLOCK_PX.0,
            min_h: FALLBACK_MIN_BLOCK_PX.1,
            preferred_max_h: None,
        };
    };
    let min_px = entry.min_size_for_span(span);
    TileConstraints {
        min_w: (f32::from(min_px.width).ceil() as i32).max(1),
        min_h: (f32::from(min_px.height).ceil() as i32).max(1),
        preferred_max_h: entry
            .preferred_max_height_for_span(span)
            .map(|height| (f32::from(height).ceil() as i32).max(1)),
    }
}

fn spring_items(workspace: &WorkspaceState) -> Vec<SpringboardItem> {
    workspace
        .items
        .iter()
        .cloned()
        .map(SpringboardItem::from)
        .collect()
}

fn tab_meta(workspace: &WorkspaceState) -> HashMap<String, SpringboardTabMeta> {
    workspace
        .tabs
        .iter()
        .map(|(id, tab)| {
            let title = tab.title.clone().map_or_else(
                || SharedString::from(tab.plugin.clone()),
                SharedString::from,
            );
            (
                id.clone(),
                SpringboardTabMeta {
                    id: id.clone(),
                    title,
                    default_span: (8, 6),
                },
            )
        })
        .collect()
}

/// Separate GPUI slice that mirrors the [`SpringboardState`] for host reads and window clamping.
pub struct CanvasLayoutSlice {
    pub(crate) viewport: SharedViewport,
    pub(crate) stage_bounds: Bounds<Pixels>,
    pub(crate) live_stage_px: CanvasSizePx,
    pub(crate) min_stage_px: CanvasSizePx,
    pub(crate) min_window_px: (f32, f32),
    pub(crate) resize_mode: CanvasResizeMode,
    pub(crate) rtl: bool,
    pub(crate) editing: bool,
    pub(crate) in_window_menu_height: f32,
    pub(crate) pane_sizes: HashMap<String, Size<Pixels>>,
    pub(crate) selected_item_id: Option<String>,
    pub(crate) active: bool,
    pub(crate) layout_epoch: u64,
    pub(crate) stage_renders: usize,
    entries: PluginEntryMap,
    springboard: Entity<SpringboardState>,
    _springboard_sub: Subscription,
}

crate::impl_debug_non_exhaustive!(CanvasLayoutSlice, live_stage_px, resize_mode, active);

impl CanvasLayoutSlice {
    pub(crate) fn from_workspace(
        viewport: SharedViewport,
        rtl: bool,
        editing: bool,
        in_window_menu_height: f32,
        workspace: &WorkspaceState,
        entries: Option<&PluginEntryMap>,
        cx: &mut Context<Self>,
    ) -> Self {
        let vp_size = viewport
            .lock()
            .map(|guard| *guard)
            .unwrap_or(FALLBACK_VIEWPORT_SIZE);
        let entries = entries.cloned().unwrap_or_default();
        let stage_bounds = stage_bounds_for(vp_size, in_window_menu_height);
        let config = config_for(workspace, rtl, editing);
        let constraints = constraints_for_tabs(&workspace.tabs, &entries);
        let springboard = cx.new(|_| SpringboardState::new(config, constraints.clone()));
        springboard.update(cx, |state, cx| {
            state.sync(
                spring_items(workspace),
                tab_meta(workspace),
                config,
                constraints,
                cx,
            );
            state.note_stage_bounds(stage_bounds, cx);
        });
        let sub = cx.observe(&springboard, |this, springboard, cx| {
            this.refresh_from(&springboard, cx);
            cx.notify();
        });
        let fallback_fixed = CanvasSizePx {
            width: MIN_STAGE_WIDTH,
            height: MIN_STAGE_HEIGHT,
        };
        let mut slice = Self {
            viewport,
            stage_bounds,
            live_stage_px: fallback_fixed,
            min_stage_px: fallback_fixed,
            min_window_px: compute_min_window_px(
                fallback_fixed,
                workspace.resize_mode,
                in_window_menu_height,
            ),
            resize_mode: workspace.resize_mode,
            rtl,
            editing,
            in_window_menu_height,
            pane_sizes: HashMap::new(),
            selected_item_id: None,
            active: false,
            layout_epoch: 1,
            stage_renders: 0,
            entries,
            springboard: springboard.clone(),
            _springboard_sub: sub,
        };
        slice.refresh_from(&springboard, cx);
        slice
    }

    pub(crate) fn springboard(&self) -> &Entity<SpringboardState> {
        &self.springboard
    }

    /// Mirrors [`SpringboardState`] metrics into the host-facing caches.
    fn refresh_from(&mut self, springboard: &Entity<SpringboardState>, cx: &App) {
        let state = springboard.read(cx);
        self.min_stage_px = state.min_stage_px();
        self.live_stage_px = state.live_stage_px();
        self.selected_item_id = state.selected_item_id().map(str::to_owned);
        self.active = state.active_interaction();
        self.pane_sizes.clear();
        for item in state.items() {
            for tab_id in item.tab_ids() {
                if let Some(pane) = state.tab_body_size(tab_id) {
                    self.pane_sizes.insert(tab_id.clone(), pane);
                }
            }
        }
        self.min_window_px = compute_min_window_px(
            self.min_stage_px,
            self.resize_mode,
            self.in_window_menu_height,
        );
    }

    pub(crate) fn sync(
        &mut self,
        rtl: bool,
        in_window_menu_height: f32,
        workspace: &WorkspaceState,
        entries: Option<&PluginEntryMap>,
        cx: &mut Context<Self>,
    ) {
        if let Some(entries) = entries {
            self.entries = entries.clone();
        }
        self.rtl = rtl;
        self.in_window_menu_height = in_window_menu_height;
        self.resize_mode = workspace.resize_mode;
        if let Ok(guard) = self.viewport.lock() {
            let next_bounds = stage_bounds_for(*guard, in_window_menu_height);
            if self.stage_bounds != next_bounds {
                self.stage_bounds = next_bounds;
                let sb = self.springboard.clone();
                sb.update(cx, |state, _| {
                    let _ = state.note_stage_bounds_quiet(next_bounds);
                });
            }
        }
        self.layout_epoch = self.layout_epoch.saturating_add(1);
        let config = config_for(workspace, rtl, self.editing);
        let constraints = constraints_for_tabs(&workspace.tabs, &self.entries);
        let springboard = self.springboard.clone();
        springboard.update(cx, |state, cx| {
            state.sync(
                spring_items(workspace),
                tab_meta(workspace),
                config,
                constraints,
                cx,
            );
        });
        self.refresh_from(&springboard, cx);
        cx.notify();
    }

    pub(crate) fn set_editing(&mut self, editing: bool, cx: &mut Context<Self>) {
        if self.editing == editing {
            return;
        }
        self.editing = editing;
        let springboard = self.springboard.clone();
        springboard.update(cx, |state, cx| state.set_editing(editing, cx));
        self.refresh_from(&springboard, cx);
        cx.notify();
    }

    pub(crate) fn note_viewport_size(
        &mut self,
        vp_size: Size<Pixels>,
        in_window_menu_height: f32,
        workspace: &WorkspaceState,
        entries: Option<&PluginEntryMap>,
    ) -> bool {
        if let Some(entries) = entries {
            self.entries = entries.clone();
        }
        if let Ok(mut guard) = self.viewport.lock() {
            *guard = vp_size;
        }
        self.in_window_menu_height = in_window_menu_height;
        let next_bounds = stage_bounds_for(vp_size, in_window_menu_height);
        let changed = self.stage_bounds != next_bounds || self.resize_mode != workspace.resize_mode;
        self.stage_bounds = next_bounds;
        self.resize_mode = workspace.resize_mode;
        changed
    }

    /// Pushes the latest stage bounds into the springboard inline during `render()` without
    /// triggering a circular `cx.notify()` cascade back into `CanvasStageView`.
    pub(crate) fn flush_stage_bounds(&mut self, cx: &mut Context<Self>) {
        let bounds = self.stage_bounds;
        let springboard = self.springboard.clone();
        let changed = springboard.update(cx, |state, _| state.note_stage_bounds_quiet(bounds));
        if changed {
            self.refresh_from(&springboard, cx);
        }
    }

    pub(crate) fn viewport_stage_px(&self) -> CanvasSizePx {
        CanvasSizePx {
            width: (f32::from(self.stage_bounds.size.width).floor() as i32).max(MIN_STAGE_WIDTH),
            height: (f32::from(self.stage_bounds.size.height).floor() as i32).max(MIN_STAGE_HEIGHT),
        }
    }

    pub(crate) fn tab_pane_size(&self, tab_id: &str) -> Option<Size<Pixels>> {
        self.pane_sizes.get(tab_id).copied()
    }

    pub(crate) fn active_interaction(&self) -> bool {
        self.active
    }

    pub(crate) fn set_selected_item_id(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.selected_item_id = id.clone();
        let springboard = self.springboard.clone();
        springboard.update(cx, |state, cx| state.set_selected_item(id, cx));
    }

    /// Routes a pointer move to any active Springboard drag/resize session.
    pub(crate) fn route_pointer_move(
        slice: &Entity<Self>,
        position: Point<Pixels>,
        cx: &mut App,
    ) -> bool {
        let springboard = slice.read(cx).springboard.clone();
        SpringboardState::route_pointer_move(&springboard, position, cx)
    }

    /// Ends the active session and commits any resulting layout to the workbench.
    pub(crate) fn finish_interaction(
        slice: &Entity<Self>,
        state: &Entity<WorkbenchState>,
        cx: &mut App,
    ) {
        let springboard = slice.read(cx).springboard.clone();
        let event = springboard.update(cx, |springboard, cx| springboard.finish_interaction(cx));
        if let Some(SpringboardEvent::CommitItems(items)) = event {
            let items: Vec<CanvasItem> = items.into_iter().map(CanvasItem::from).collect();
            state.update(cx, |state, cx| state.commit_canvas_items(items, cx));
        }
        slice.update(cx, |slice, _| slice.active = false);
    }

    pub(crate) fn cancel_interaction(slice: &Entity<Self>, cx: &mut App) {
        let springboard = slice.read(cx).springboard.clone();
        SpringboardState::cancel_interaction(&springboard, cx);
        slice.update(cx, |slice, _| slice.active = false);
    }

    pub(crate) fn auto_place_span(
        &self,
        items: &[CanvasItem],
        tabs: &BTreeMap<String, TabRecord>,
        new_item_id: String,
        tab_id: String,
        preferred_span: (u16, u16),
        registry: &PluginRegistry,
    ) -> Option<Vec<CanvasItem>> {
        let entries = registry.entry_map();
        let constraints = constraints_for_tabs(tabs, &entries);
        let spring_items: Vec<SpringboardItem> =
            items.iter().cloned().map(SpringboardItem::from).collect();
        springboard::solver::auto_place(
            &spring_items,
            &new_item_id,
            &tab_id,
            preferred_span,
            self.resize_mode,
            self.live_stage_px,
            &constraints,
        )
        .map(|solved| solved.into_iter().map(CanvasItem::from).collect())
    }

    pub(crate) fn record_stage_render(&mut self) {
        self.stage_renders = self.stage_renders.saturating_add(1);
    }

    #[cfg(test)]
    pub(crate) fn stage_renders_for_test(&self) -> usize {
        self.stage_renders
    }
}
