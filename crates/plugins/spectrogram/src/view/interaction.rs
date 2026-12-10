//! Pointer hover, scroll-zoom, wipe-handle drag, and click-to-seek handlers for `SpectrogramView`.

use super::*;

impl SpectrogramView {
    fn hover_at(&self, point: PlotPoint, size: (f32, f32), cx: &App) -> Option<HoverData> {
        let tracks = self.render_tracks(cx);
        if tracks.is_empty() {
            return None;
        }
        let layout = render::compute_layout(size.0, size.1, &tracks, &self.config);
        let config = &self.config;
        let compare = tracks.len() >= 2;
        let wipe = compare && matches!(config.compare_layout, CompareLayout::Wipe);
        let diff = compare && matches!(config.compare_layout, CompareLayout::Diff);
        let (track_a, track_b) = resolve_compare_pair(config, tracks.len());
        let max_hz = self.max_hz().max(1.0);
        for slot in &layout {
            if !contains(slot.rect, point) {
                continue;
            }
            let track_index = if wipe {
                let split_x = slot.rect.x + self.wipe_pos * slot.rect.w;
                if point.x <= split_x { track_a } else { track_b }
            } else if diff {
                track_a
            } else {
                slot.track_index
            };
            let x_norm = ((point.x - slot.rect.x) / slot.rect.w).clamp(0.0, 1.0);
            let y_norm = ((slot.rect.bottom() - point.y) / slot.rect.h).clamp(0.0, 1.0);
            let (time_norm, y_frac) = self.viewport.screen_to_norm(x_norm, y_norm);
            let time_norm = f64::from(time_norm.clamp(0.0, 1.0));
            let total = self.track_time_scale(track_index, &tracks);
            let time_sec = time_norm * total;
            let hz = SpectrogramData::y_frac_to_hz(y_frac, max_hz, config.freq_scale);
            let lane_index = if wipe || diff { 0 } else { slot.lane_index };
            return Some(HoverData {
                time_norm,
                time_sec,
                hz,
                track_index,
                lane_index,
            });
        }
        None
    }

    pub(crate) fn set_hover(
        &mut self,
        point: Option<(PlotPoint, (f32, f32))>,
        cx: &mut Context<Self>,
    ) {
        let next = match point {
            Some((point, size)) => self.hover_at(point, size, cx),
            None => None,
        };
        if self.hover != next {
            self.hover = next;
            cx.notify();
        }
    }

    pub(crate) fn on_scroll(&mut self, event: &PlotScrollEvent, cx: &mut Context<Self>) {
        let tracks = self.render_tracks(cx);
        let layout = render::compute_layout(event.size.0, event.size.1, &tracks, &self.config);
        // The wheel may sit in a gap between stacked tracks or on the axis gutter; the shared
        // viewport is the same, so anchor on the first plot instead of ignoring the gesture.
        let Some(slot) = layout
            .iter()
            .find(|slot| contains(slot.rect, event.point))
            .or_else(|| layout.first())
        else {
            return;
        };
        let x_norm = ((event.point.x - slot.rect.x) / slot.rect.w).clamp(0.0, 1.0);
        let y_norm = ((slot.rect.bottom() - event.point.y) / slot.rect.h).clamp(0.0, 1.0);
        let factor = if event.delta_y > 0.0 {
            ZOOM_STEP
        } else {
            1.0 / ZOOM_STEP
        };
        if event.shift {
            self.viewport.zoom_freq_at(y_norm, factor);
        } else {
            self.viewport.zoom_time_at(x_norm, factor);
        }
        cx.notify();
    }

    pub(crate) fn on_mouse_down(
        &mut self,
        event: &PlotPointerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        if event.click_count >= 2 {
            self.drag = None;
            self.viewport.reset();
            cx.notify();
            return;
        }
        let tracks = self.render_tracks(cx);
        let layout = render::compute_layout(event.size.0, event.size.1, &tracks, &self.config);
        let config = self.config;
        let compare = tracks.len() >= 2;
        let wipe = compare && matches!(config.compare_layout, CompareLayout::Wipe);
        let diff = compare && matches!(config.compare_layout, CompareLayout::Diff);
        for slot in &layout {
            if !contains(slot.rect, event.point) {
                continue;
            }
            if wipe {
                let split_x = slot.rect.x + self.wipe_pos * slot.rect.w;
                if (event.point.x - split_x).abs() <= WIPE_HIT_RADIUS {
                    self.drag = Some(DragState::Wipe { plot: slot.rect });
                    cx.notify();
                    return;
                }
            }
            let track_index = if diff {
                resolve_compare_pair(&config, tracks.len()).0
            } else {
                slot.track_index
            };
            let track_id = tracks
                .get(track_index)
                .map_or_else(|| tracks[slot.track_index].track_id, |track| track.track_id);
            self.drag = Some(DragState::Pointer {
                slot_track_id: track_id,
                slot_track_index: slot.track_index,
                plot: slot.rect,
                start: event.point,
                moved: false,
                start_pan: (self.viewport.time_pan, self.viewport.freq_pan),
            });
            cx.notify();
            return;
        }
    }

    pub(crate) fn on_mouse_move(&mut self, event: &PlotPointerEvent, cx: &mut Context<Self>) {
        match self.drag {
            Some(DragState::Wipe { plot }) => {
                let next = ((event.point.x - plot.x) / plot.w).clamp(0.05, 0.95);
                if (self.wipe_pos - next).abs() > 0.000_5 {
                    self.wipe_pos = next;
                    cx.notify();
                }
            }
            Some(DragState::Pointer {
                start,
                plot,
                start_pan,
                ..
            }) => {
                let dx = event.point.x - start.x;
                let dy = event.point.y - start.y;
                if !matches!(self.drag, Some(DragState::Pointer { moved: true, .. }))
                    && dx.hypot(dy) > DRAG_THRESHOLD
                    && let Some(DragState::Pointer { moved, .. }) = &mut self.drag
                {
                    *moved = true;
                }
                if matches!(self.drag, Some(DragState::Pointer { moved: true, .. }))
                    && self.viewport.is_zoomed()
                {
                    self.viewport.time_pan = start_pan.0;
                    self.viewport.freq_pan = start_pan.1;
                    self.viewport.pan_by(dx / plot.w, -dy / plot.h);
                    cx.notify();
                }
            }
            None => {}
        }
    }

    pub(crate) fn on_mouse_up(&mut self, event: &PlotPointerEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        let DragState::Pointer {
            slot_track_id,
            slot_track_index,
            plot,
            start,
            moved,
            ..
        } = drag
        else {
            cx.notify();
            return;
        };
        let dx = event.point.x - start.x;
        let dy = event.point.y - start.y;
        if moved || dx.hypot(dy) > DRAG_THRESHOLD {
            cx.notify();
            return;
        }
        let tracks = self.render_tracks(cx);
        if tracks.is_empty() {
            return;
        }
        let config = self.config;
        let compare = tracks.len() >= 2;
        let mut track_id = slot_track_id;
        let mut target_index = slot_track_index;
        if compare {
            let (track_a, track_b) = resolve_compare_pair(&config, tracks.len());
            match config.compare_layout {
                CompareLayout::Wipe => {
                    let split_x = plot.x + self.wipe_pos * plot.w;
                    let index = if event.point.x <= split_x {
                        track_a
                    } else {
                        track_b
                    };
                    if let Some(track) = tracks.get(index) {
                        track_id = track.track_id;
                        target_index = index;
                    }
                }
                CompareLayout::Diff => {
                    if let Some(track) = tracks.get(track_a) {
                        track_id = track.track_id;
                        target_index = track_a;
                    }
                }
                _ => {}
            }
        }
        let x_norm = ((event.point.x - plot.x) / plot.w).clamp(0.0, 1.0);
        let (time_norm, _) = self.viewport.screen_to_norm(x_norm, 0.5);
        let total = self.track_time_scale(target_index, &tracks);
        if total <= 0.0 {
            return;
        }
        let seconds = f64::from(time_norm.clamp(0.0, 1.0)) * total;
        self.host
            .services()
            .seek_or_play_track(track_id, seconds.max(0.0), cx);
    }
}
