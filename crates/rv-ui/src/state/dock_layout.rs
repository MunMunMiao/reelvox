//! Reactive slice for dock open flags, live resize drag previews, and viewport layout.

use super::WorkbenchState;
use gpui_kit::{App, Context, Entity, Pixels, Point};
use rv_core::{DockZoneId, DockZones, SplitAxis, WorkspaceState};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Pointer drag that continues outside the 6px resize strip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResizeDrag {
    pub zone: DockZoneId,
    pub start_cursor: f32,
    pub start_size: f32,
    pub(super) preferred_size: i64,
}

#[derive(Debug)]
pub(crate) struct SplitDrag {
    pub(crate) split_id: String,
    pub(crate) handle_index: usize,
    pub(crate) start_cursor: f32,
    pub(crate) start_sizes: Vec<f32>,
}

#[derive(Debug)]
struct SplitResize {
    drag: SplitDrag,
    zone: DockZoneId,
    axis: SplitAxis,
    mins: Rc<[f32]>,
    sizes: Vec<f32>,
}

/// Lock-free shared viewport dimensions updated by [`WorkbenchState::note_viewport`].
#[derive(Debug)]
pub(super) struct SharedViewport {
    width_bits: AtomicU64,
    height_bits: AtomicU64,
}

impl SharedViewport {
    pub(super) fn new(width: f64, height: f64) -> Self {
        Self {
            width_bits: AtomicU64::new(width.to_bits()),
            height_bits: AtomicU64::new(height.to_bits()),
        }
    }

    pub(super) fn set(&self, width: f64, height: f64) {
        self.width_bits.store(width.to_bits(), Ordering::Relaxed);
        self.height_bits.store(height.to_bits(), Ordering::Relaxed);
    }

    pub(super) fn get(&self) -> (f64, f64) {
        (
            f64::from_bits(self.width_bits.load(Ordering::Relaxed)),
            f64::from_bits(self.height_bits.load(Ordering::Relaxed)),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DockZoneMetrics {
    open: bool,
    size: i64,
}

fn popped_out_tabs(workspace: &WorkspaceState) -> Vec<String> {
    workspace
        .popouts
        .values()
        .filter_map(|record| record.tab_id.clone())
        .collect()
}

/// Fine-grained reactive slice for dock dimensions, open state, and live drag preview.
///
/// Updating and notifying this entity during `MouseMove` resize drags keeps
/// `WorkbenchState::cx.notify()` at zero so unaffected sibling views stay retained.
#[derive(Debug)]
pub struct DockLayoutSlice {
    shared_viewport: Arc<SharedViewport>,
    last_viewport: (f64, f64),
    is_rtl: bool,
    left: DockZoneMetrics,
    right: DockZoneMetrics,
    bottom: DockZoneMetrics,
    bottom_popped_out: bool,
    pub(crate) dock_zones: DockZones,
    popped_out_tabs: Vec<String>,
    docks_resizing: bool,
    resize_drag: Option<ResizeDrag>,
    split_resize: Option<SplitResize>,
    revision: u64,
}

impl DockLayoutSlice {
    pub(super) fn from_state(
        shared_viewport: Arc<SharedViewport>,
        is_rtl: bool,
        workspace: &WorkspaceState,
    ) -> Self {
        let last_viewport = shared_viewport.get();
        Self {
            shared_viewport,
            last_viewport,
            is_rtl,
            left: DockZoneMetrics {
                open: workspace.docks.left.open,
                size: workspace.docks.left.size,
            },
            right: DockZoneMetrics {
                open: workspace.docks.right.open,
                size: workspace.docks.right.size,
            },
            bottom: DockZoneMetrics {
                open: workspace.docks.bottom.open,
                size: workspace.docks.bottom.size,
            },
            bottom_popped_out: workspace.bottom_dock_popped_out_window_id.is_some(),
            dock_zones: workspace.docks.clone(),
            popped_out_tabs: popped_out_tabs(workspace),
            docks_resizing: false,
            resize_drag: None,
            split_resize: None,
            revision: 0,
        }
    }

    pub fn viewport(&self) -> (f64, f64) {
        self.shared_viewport.get()
    }

    pub fn is_rtl(&self) -> bool {
        self.is_rtl
    }

    pub fn dock_open(&self, zone: DockZoneId) -> bool {
        self.zone(zone).open
    }

    pub fn dock_size(&self, zone: DockZoneId) -> i64 {
        self.zone(zone).size
    }

    pub fn bottom_popped_out(&self) -> bool {
        self.bottom_popped_out
    }

    pub(crate) fn tab_is_popped_out(&self, tab_id: &str) -> bool {
        self.popped_out_tabs.iter().any(|id| id == tab_id)
    }

    pub fn right_drawer_open(&self) -> bool {
        self.viewport().0 <= f64::from(rv_core::RIGHT_DRAWER_MAX_WIDTH) && self.right.open
    }

    pub fn docks_resizing(&self) -> bool {
        self.docks_resizing
    }

    pub fn resize_drag(&self) -> Option<ResizeDrag> {
        self.resize_drag
    }

    pub(crate) fn split_drag_zone(&self) -> Option<DockZoneId> {
        self.split_resize.as_ref().map(|resize| resize.zone)
    }

    pub(crate) fn split_sizes(&self, split_id: &str) -> Option<&[f32]> {
        self.split_resize
            .as_ref()
            .filter(|resize| resize.drag.split_id == split_id)
            .map(|resize| resize.sizes.as_slice())
    }

    pub(crate) fn split_handle_active(&self, split_id: &str, index: usize) -> bool {
        self.split_resize.as_ref().is_some_and(|resize| {
            resize.drag.split_id == split_id && resize.drag.handle_index == index
        })
    }

    pub(crate) fn pointer_resize_active(&self) -> bool {
        self.resize_drag.is_some() || self.split_resize.is_some()
    }

    pub(crate) fn route_pointer_resize(layout: &Entity<Self>, point: Point<Pixels>, cx: &mut App) {
        if layout.read(cx).pointer_resize_active() {
            layout.update(cx, |layout, cx| layout.update_pointer_resize(point, cx));
        }
    }

    pub(crate) fn begin_split_drag(
        &mut self,
        drag: SplitDrag,
        zone: DockZoneId,
        axis: SplitAxis,
        mins: Rc<[f32]>,
        cx: &mut Context<Self>,
    ) {
        self.split_resize = Some(SplitResize {
            sizes: drag.start_sizes.clone(),
            drag,
            zone,
            axis,
            mins,
        });
        cx.notify();
    }

    fn update_pointer_resize(&mut self, point: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(resize) = &mut self.split_resize {
            let drag = &resize.drag;
            let delta = match resize.axis {
                SplitAxis::Horizontal if self.is_rtl => drag.start_cursor - point.x.as_f32(),
                SplitAxis::Horizontal => point.x.as_f32() - drag.start_cursor,
                SplitAxis::Vertical => point.y.as_f32() - drag.start_cursor,
            };
            let sizes = crate::dock::split_handle_sizes(
                &drag.start_sizes,
                drag.handle_index,
                delta,
                &resize.mins,
            );
            if sizes != resize.sizes {
                resize.sizes = sizes;
                cx.notify();
            }
        } else if let Some(drag) = self.resize_drag {
            let cursor = if drag.zone == DockZoneId::Bottom {
                point.y
            } else {
                point.x
            };
            self.update_resize_drag(cursor.as_f32(), cx);
        }
    }

    fn finish_split_drag(&mut self, cx: &mut Context<Self>) -> Option<SplitResize> {
        let resize = self.split_resize.take()?;
        cx.notify();
        Some(resize)
    }

    pub(crate) fn cancel_pointer_resize(&mut self, cx: &mut Context<Self>) {
        self.finish_split_drag(cx);
        self.cancel_resize_drag(cx);
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn resize_size(&self, zone: DockZoneId) -> f64 {
        self.zone(zone).size as f64
    }

    pub fn dock_track_widths(&self, in_drawer: bool) -> rv_core::ResolvedDockTrackWidths {
        resolve_workbench_dock_widths(
            self.viewport().0,
            self.left.open && !in_drawer,
            self.left.size as f64,
            self.right.open && (in_drawer || !self.right_drawer_open()),
            self.right.size as f64,
        )
    }

    pub fn dock_size_limits(&self, zone: DockZoneId) -> (f64, f64, f64) {
        let resolve = |requested| f64::from(self.resolved_dock_size(zone, requested));
        (
            resolve(f64::from(preferred_dock_size(zone, 0.0))),
            resolve(f64::from(preferred_dock_size(zone, 10_000.0))),
            resolve(self.resize_size(zone)),
        )
    }

    pub fn bottom_dock_height(&self) -> f32 {
        rv_core::clamp_bottom_dock_height(self.bottom.size as f64, Some(self.viewport().1)) as f32
    }

    pub fn begin_resize_drag(
        &mut self,
        zone: DockZoneId,
        start_cursor: f32,
        cx: &mut Context<Self>,
    ) {
        self.resize_drag = Some(ResizeDrag {
            zone,
            start_cursor,
            start_size: self.dock_size_limits(zone).2 as f32,
            preferred_size: self.zone(zone).size,
        });
        self.docks_resizing = true;
        self.revision = self.revision.wrapping_add(1);
        cx.notify();
    }

    pub fn update_resize_drag(&mut self, cursor: f32, cx: &mut Context<Self>) {
        let Some(drag) = self.resize_drag else {
            return;
        };
        let delta = cursor - drag.start_cursor;
        let next_size = if delta == 0.0 {
            i64::from(preferred_dock_size(drag.zone, drag.preferred_size as f64))
        } else {
            let signed = match drag.zone {
                DockZoneId::Left if !self.is_rtl => delta,
                DockZoneId::Right if self.is_rtl => delta,
                _ => -delta,
            };
            let target = (drag.start_size + signed).round() as i32;
            let mut min = preferred_dock_size(drag.zone, 0.0);
            let mut max = preferred_dock_size(drag.zone, 10_000.0);
            // Both side docks can be scaled together when they share a narrow window.
            while min < max {
                let middle = min + (max - min) / 2;
                if self.resolved_dock_size(drag.zone, f64::from(middle)) < target {
                    min = middle + 1;
                } else {
                    max = middle;
                }
            }
            i64::from(preferred_dock_size(drag.zone, f64::from(min)))
        };
        if self.zone(drag.zone).size != next_size {
            self.zone_mut(drag.zone).size = next_size;
            self.revision = self.revision.wrapping_add(1);
            cx.notify();
        }
    }

    pub fn set_dock_width_preview(&mut self, zone: DockZoneId, width: f64, cx: &mut Context<Self>) {
        let next_size = i64::from(preferred_dock_size(zone, width));
        if self.zone(zone).size != next_size {
            self.zone_mut(zone).size = next_size;
            self.revision = self.revision.wrapping_add(1);
            cx.notify();
        }
    }

    pub fn set_docks_resizing(&mut self, resizing: bool, cx: &mut Context<Self>) {
        if self.docks_resizing == resizing {
            return;
        }
        self.docks_resizing = resizing;
        self.revision = self.revision.wrapping_add(1);
        cx.notify();
    }

    pub fn cancel_resize_drag(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        if let Some(drag) = self.resize_drag.take() {
            if self.zone(drag.zone).size != drag.preferred_size {
                self.zone_mut(drag.zone).size = drag.preferred_size;
            }
            changed = true;
        }
        if self.docks_resizing {
            self.docks_resizing = false;
            changed = true;
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
            cx.notify();
        }
    }

    pub(super) fn commit(&mut self, cx: &mut Context<Self>) -> ((i64, i64, i64), bool) {
        let was_active = self.resize_drag.take().is_some() || self.docks_resizing;
        self.docks_resizing = false;
        if was_active {
            self.revision = self.revision.wrapping_add(1);
            cx.notify();
        }
        (
            (self.left.size, self.right.size, self.bottom.size),
            was_active,
        )
    }

    pub(super) fn sync_from_state(
        &mut self,
        is_rtl: bool,
        workspace: &WorkspaceState,
        cx: &mut Context<Self>,
    ) {
        let viewport = self.shared_viewport.get();
        let active_drag_zone = self.resize_drag.map(|drag| drag.zone);
        let next_left = DockZoneMetrics {
            open: workspace.docks.left.open,
            size: if active_drag_zone == Some(DockZoneId::Left) {
                self.left.size
            } else {
                workspace.docks.left.size
            },
        };
        let next_right = DockZoneMetrics {
            open: workspace.docks.right.open,
            size: if active_drag_zone == Some(DockZoneId::Right) {
                self.right.size
            } else {
                workspace.docks.right.size
            },
        };
        let next_bottom = DockZoneMetrics {
            open: workspace.docks.bottom.open,
            size: if active_drag_zone == Some(DockZoneId::Bottom) {
                self.bottom.size
            } else {
                workspace.docks.bottom.size
            },
        };
        let next_popped = workspace.bottom_dock_popped_out_window_id.is_some();
        let next_popped_tabs = popped_out_tabs(workspace);
        let changed = self.last_viewport != viewport
            || self.is_rtl != is_rtl
            || self.left != next_left
            || self.right != next_right
            || self.bottom != next_bottom
            || self.bottom_popped_out != next_popped
            || self.dock_zones != workspace.docks
            || self.popped_out_tabs != next_popped_tabs;
        if !changed {
            return;
        }
        self.last_viewport = viewport;
        self.is_rtl = is_rtl;
        self.left = next_left;
        self.right = next_right;
        self.bottom = next_bottom;
        self.bottom_popped_out = next_popped;
        self.dock_zones = workspace.docks.clone();
        self.popped_out_tabs = next_popped_tabs;
        self.revision = self.revision.wrapping_add(1);
        cx.notify();
    }

    pub(super) fn notify_viewport_change(&mut self, cx: &mut Context<Self>) {
        let viewport = self.shared_viewport.get();
        if self.last_viewport != viewport {
            self.last_viewport = viewport;
            self.revision = self.revision.wrapping_add(1);
            cx.notify();
        }
    }

    fn zone(&self, zone: DockZoneId) -> DockZoneMetrics {
        match zone {
            DockZoneId::Left => self.left,
            DockZoneId::Right => self.right,
            DockZoneId::Bottom => self.bottom,
        }
    }

    fn zone_mut(&mut self, zone: DockZoneId) -> &mut DockZoneMetrics {
        match zone {
            DockZoneId::Left => &mut self.left,
            DockZoneId::Right => &mut self.right,
            DockZoneId::Bottom => &mut self.bottom,
        }
    }

    fn resolved_dock_size(&self, zone: DockZoneId, requested: f64) -> i32 {
        let viewport = self.viewport();
        if zone == DockZoneId::Bottom {
            return rv_core::clamp_bottom_dock_height(requested, Some(viewport.1));
        }
        let drawer_open = self.right_drawer_open();
        let widths = resolve_workbench_dock_widths(
            viewport.0,
            self.left.open && !(drawer_open && zone == DockZoneId::Right),
            if zone == DockZoneId::Left {
                requested
            } else {
                self.left.size as f64
            },
            self.right.open && !(drawer_open && zone == DockZoneId::Left),
            if zone == DockZoneId::Right {
                requested
            } else {
                self.right.size as f64
            },
        );
        match zone {
            DockZoneId::Left => widths.left,
            _ => widths.right,
        }
    }
}

pub(super) fn preferred_dock_size(zone: DockZoneId, width: f64) -> i32 {
    use rv_core::*;
    match zone {
        DockZoneId::Left => clamp_range(
            width,
            NARROW_DOCK_WIDTH_MIN,
            LEFT_DOCK_WIDTH_MAX,
            LEFT_DOCK_WIDTH_DEFAULT,
        ),
        DockZoneId::Right => clamp_range(
            width,
            NARROW_DOCK_WIDTH_MIN,
            RIGHT_DOCK_WIDTH_MAX,
            RIGHT_DOCK_WIDTH_DEFAULT,
        ),
        DockZoneId::Bottom => clamp_bottom_dock_height(width, None),
    }
}

/// Resolves horizontal dock widths with a proportional `<= 42%` clamp on medium-narrow
/// viewports (`1000..=1440px`) so an open right dock never squeezes the track table.
pub(crate) fn resolve_workbench_dock_widths(
    viewport_width: f64,
    left_open: bool,
    left_size: f64,
    right_open: bool,
    right_size: f64,
) -> rv_core::ResolvedDockTrackWidths {
    let effective_right = if right_open
        && viewport_width > f64::from(rv_core::RIGHT_DRAWER_MAX_WIDTH)
        && viewport_width <= 1440.0
    {
        let max_right = (viewport_width * 0.42)
            .floor()
            .max(f64::from(rv_core::RIGHT_DOCK_WIDTH_MIN));
        right_size.min(max_right)
    } else {
        right_size
    };
    rv_core::resolve_dock_track_widths(
        viewport_width,
        left_open,
        left_size,
        right_open,
        effective_right,
    )
}

impl WorkbenchState {
    pub fn dock_layout_slice(&self) -> &Entity<DockLayoutSlice> {
        &self.dock_layout
    }

    pub fn set_docks_resizing(&mut self, resizing: bool, cx: &mut Context<Self>) {
        self.dock_layout
            .update(cx, |layout, cx| layout.set_docks_resizing(resizing, cx));
    }

    pub fn toggle_dock(&mut self, zone: DockZoneId, cx: &mut Context<Self>) {
        let open = !self.workspace.docks.zone(zone).open;
        self.set_dock_open(zone, open, cx);
    }

    pub fn set_dock_open(&mut self, zone: DockZoneId, open: bool, cx: &mut Context<Self>) {
        if zone == DockZoneId::Bottom
            && let Some(window_id) = self.workspace.bottom_dock_popped_out_window_id.clone()
        {
            self.focus_popout_window(&window_id, cx);
            return;
        }
        let clearing_context = !open && self.context_zone == Some(zone);
        if self.workspace.docks.zone(zone).open == open && !clearing_context {
            return;
        }
        self.workspace.docks.zone_mut(zone).open = open;
        if clearing_context {
            self.set_context_tab(None, None, cx);
        }
        self.publish_workspace(cx);
    }

    pub fn set_dock_width(&mut self, zone: DockZoneId, width: f64, cx: &mut Context<Self>) {
        let next_size = i64::from(preferred_dock_size(zone, width));
        if self.dock_layout.read(cx).docks_resizing() {
            self.dock_layout.update(cx, |layout, cx| {
                layout.set_dock_width_preview(zone, f64::from(next_size as i32), cx);
            });
        } else {
            if self.workspace.docks.zone(zone).size == next_size
                && self.dock_layout.read(cx).dock_size(zone) == next_size
            {
                return;
            }
            self.workspace.docks.zone_mut(zone).size = next_size;
            self.publish_workspace(cx);
        }
    }

    pub fn set_bottom_height(&mut self, height: f64, cx: &mut Context<Self>) {
        self.set_dock_width(DockZoneId::Bottom, height, cx);
    }

    pub fn commit_dock_sizes(&mut self, cx: &mut Context<Self>) {
        let ((left, right, bottom), was_active) =
            self.dock_layout.update(cx, |layout, cx| layout.commit(cx));
        if !was_active {
            return;
        }
        if self.workspace.docks.left.size == left
            && self.workspace.docks.right.size == right
            && self.workspace.docks.bottom.size == bottom
        {
            return;
        }
        self.workspace.docks.left.size = left;
        self.workspace.docks.right.size = right;
        self.workspace.docks.bottom.size = bottom;
        self.publish_workspace(cx);
    }

    pub fn begin_resize_drag(
        &mut self,
        zone: DockZoneId,
        start_cursor: f32,
        cx: &mut Context<Self>,
    ) {
        self.dock_layout.update(cx, |layout, cx| {
            layout.begin_resize_drag(zone, start_cursor, cx);
        });
    }

    pub fn update_resize_drag(&mut self, cursor: f32, cx: &mut Context<Self>) {
        self.dock_layout.update(cx, |layout, cx| {
            layout.update_resize_drag(cursor, cx);
        });
    }

    pub fn end_resize_drag(&mut self, cx: &mut Context<Self>) {
        self.commit_dock_sizes(cx);
    }

    pub(crate) fn end_pointer_resize(&mut self, cx: &mut Context<Self>) {
        if let Some(resize) = self
            .dock_layout
            .update(cx, |layout, cx| layout.finish_split_drag(cx))
        {
            if resize.sizes != resize.drag.start_sizes {
                self.commit_split_sizes(&resize.drag.split_id, &resize.sizes, cx);
            }
        } else {
            self.end_resize_drag(cx);
        }
    }

    pub(crate) fn commit_split_sizes(
        &mut self,
        split_id: &str,
        sizes: &[f32],
        cx: &mut Context<Self>,
    ) {
        // Keep subpixel proportions on readback. Tree weights must stay positive.
        const WEIGHT_PRECISION: f32 = 1024.;
        let weights = sizes
            .iter()
            .map(|size| ((size * WEIGHT_PRECISION).round() as u32).max(1))
            .collect();
        if let Err(error) = self.workspace.docks.set_weights(split_id, weights) {
            tracing::warn!(%error, %split_id, "could not resize dock split");
            return;
        }
        self.publish_workspace(cx);
    }

    pub(super) fn sync_dock_layout_slice(&mut self, cx: &mut Context<Self>) {
        let is_rtl = self.is_rtl();
        let workspace = &self.workspace;
        self.dock_layout.update(cx, |layout, cx| {
            layout.sync_from_state(is_rtl, workspace, cx);
        });
    }
}
