use gpui_kit::{Context, Pixels, Point, Window, px};
use rv_core::insertion_reorder;

use super::TrackTableView;
use super::order::{can_reorder_active_worklist, reorder_tracks_to_slot};
use crate::worklist_tabs::TrackDragPayload;

const AUTOSCROLL_ZONE_PX: Pixels = px(36.);
const AUTOSCROLL_STEP_PX: Pixels = px(18.);

impl TrackTableView {
    pub(super) fn slot_at(&self, pointer_y: Pixels, row_height: f32, row_count: usize) -> usize {
        if row_count == 0 {
            return 0;
        }
        let body_top = self.body_bounds.get().top();
        let scroll_y = self.vscroll.0.borrow().base_handle.offset().y;
        let rel_y = (pointer_y - body_top - scroll_y).as_f32().max(0.0);
        ((rel_y / row_height.max(1.0)).round() as usize).min(row_count)
    }

    pub(super) fn update_row_drag(
        &mut self,
        position: Point<Pixels>,
        drag_ids: &[i64],
        row_height: f32,
        row_count: usize,
        cx: &mut Context<Self>,
    ) {
        let can_reorder = can_reorder_active_worklist(self.state.read(cx));
        if !can_reorder || drag_ids.is_empty() {
            if self.clear_row_drag() {
                cx.notify();
            }
            return;
        }
        self.drag_pointer = Some(position);
        let slot = self.slot_at(position.y, row_height, row_count);
        let current = self.state.read(cx).track_row_ids();
        let would_change = insertion_reorder(current, drag_ids, slot)
            .is_some_and(|next| next.as_slice() != current);
        let next_slot = would_change.then_some(slot);
        if self.drop_slot != next_slot {
            self.drop_slot = next_slot;
            cx.notify();
        }
    }

    pub(super) fn clear_row_drag(&mut self) -> bool {
        self.drag_pointer = None;
        self.drag_frame_pending = false;
        self.drop_slot.take().is_some()
    }

    pub(super) fn schedule_drag_scroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pointer) = self.drag_pointer else {
            return;
        };
        let bounds = self.body_bounds.get();
        if bounds.size.height <= px(0.) {
            return;
        }
        let delta = if pointer.y < bounds.top() + AUTOSCROLL_ZONE_PX {
            AUTOSCROLL_STEP_PX
        } else if pointer.y > bounds.bottom() - AUTOSCROLL_ZONE_PX {
            -AUTOSCROLL_STEP_PX
        } else {
            return;
        };
        if self.drag_frame_pending {
            return;
        }
        self.drag_frame_pending = true;
        let view = cx.entity().clone();
        window.on_next_frame(move |window, cx| {
            view.update(cx, |this, cx| {
                this.drag_frame_pending = false;
                let Some(pointer) = this.drag_pointer else {
                    return;
                };
                if !cx.has_active_drag() {
                    if this.clear_row_drag() {
                        cx.notify();
                    }
                    return;
                }
                let moved = {
                    let handle = &this.vscroll.0.borrow().base_handle;
                    let max_y = handle.max_offset().y;
                    let mut offset = handle.offset();
                    let next_y = (offset.y + delta).clamp(-max_y, px(0.));
                    if next_y == offset.y {
                        false
                    } else {
                        offset.y = next_y;
                        handle.set_offset(offset);
                        true
                    }
                };
                if !moved {
                    return;
                }
                let row_count = this.state.read(cx).tracks().len();
                let row_h = super::row_height_px(window.rem_size());
                let slot = this.slot_at(pointer.y, row_h, row_count);
                this.drop_slot = Some(slot);
                this.schedule_drag_scroll(window, cx);
                cx.notify();
            });
        });
    }

    pub(super) fn drop_tracks(
        &mut self,
        payload: &TrackDragPayload,
        position_y: Pixels,
        row_height: f32,
        cx: &mut Context<Self>,
    ) {
        let fallback_slot = self.drop_slot;
        self.clear_row_drag();
        let active_id = self.state.read(cx).active_worklist_id();
        if active_id.is_none() || payload.source_worklist_id != active_id {
            cx.notify();
            return;
        }
        let row_count = self.state.read(cx).tracks().len();
        let bounds = self.body_bounds.get();
        let slot = if bounds.size.height > px(0.) && position_y >= bounds.top() {
            self.slot_at(position_y, row_height, row_count)
        } else {
            fallback_slot.unwrap_or(0)
        };
        self.state.update(cx, |state, cx| {
            reorder_tracks_to_slot(state, &payload.track_ids, slot, cx);
        });
        cx.notify();
    }
}

pub(super) fn drop_line(slot: Option<usize>, index: usize, row_count: usize) -> Option<bool> {
    let slot = slot?;
    if slot == index {
        Some(true)
    } else if slot == row_count && slot == index + 1 {
        Some(false)
    } else {
        None
    }
}
