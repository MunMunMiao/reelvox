use gpui_kit::{Context, KeyDownEvent, Point, ScrollStrategy, Window, px};
use rv_core::{ColumnId, TrackSelectMode, find_next_type_find_index};
use rv_plugin_api::Invocation;

use super::TrackTableView;
use super::clipboard;
use super::inline_edit::inline_field_for_column;
use super::order::move_selected_tracks_by;
use super::playback;
use super::selection::{move_selection_with_mode, select_track_with_mode};
use super::sorting::toggle_column_sort;
use crate::state::LibraryState;

const PAGE_STEP_ROWS: isize = 12;
const TYPE_FIND_RESET_MS: u128 = 900;
const KEYBOARD_MENU_INSET_PX: f32 = 12.;

fn is_context_key(event: &KeyDownEvent) -> bool {
    let key = event.keystroke.key.as_str();
    matches!(key, "contextmenu" | "context-menu" | "menu")
        || (key == "f10" && event.keystroke.modifiers.shift)
}

impl TrackTableView {
    pub(super) fn handle_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.inline_edit.is_some() {
            return;
        }
        let mods = ev.keystroke.modifiers;
        let cmd = mods.platform || mods.control;
        let key = ev.keystroke.key.as_str();

        if key == "escape" {
            self.dismiss_row_menu(cx);
            self.dismiss_header_menu(cx);
            self.dismiss_canvas_menu(cx);
            if self.clear_row_drag() {
                cx.notify();
            }
            if self.resize.take().is_some() {
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }

        if is_context_key(ev) {
            let bounds = self.body_bounds.get();
            let active = self.state.read(cx).active_track_id();
            if let Some(track_id) =
                active.or_else(|| self.state.read(cx).track_row_ids().first().copied())
            {
                let idx = self.state.read(cx).track_index(track_id).unwrap_or(0);
                let scroll_y = self.vscroll.0.borrow().base_handle.offset().y;
                let row_h = super::row_height_px(window.rem_size());
                let y = bounds.top() + scroll_y + px((idx + 1) as f32 * row_h);
                let x = if self.host.services().is_rtl(cx) {
                    bounds.right() - px(KEYBOARD_MENU_INSET_PX)
                } else {
                    bounds.left() + px(KEYBOARD_MENU_INSET_PX)
                };
                self.open_row_context_menu(
                    track_id,
                    Point::new(x, y.clamp(bounds.top(), bounds.bottom())),
                    cx,
                );
            } else {
                self.open_canvas_menu(
                    Point::new(
                        bounds.left() + px(KEYBOARD_MENU_INSET_PX),
                        bounds.top() + px(super::header_height_px(window.rem_size())),
                    ),
                    cx,
                );
            }
            cx.stop_propagation();
            return;
        }

        if cmd && !mods.alt {
            match key {
                "a" if !mods.shift => {
                    self.state.update(cx, LibraryState::select_all);
                    cx.stop_propagation();
                    return;
                }
                "c" if !mods.shift => {
                    self.state.update(cx, clipboard::copy_selected_tracks);
                    cx.stop_propagation();
                    return;
                }
                "x" if !mods.shift => {
                    self.state.update(cx, clipboard::cut_selected_tracks);
                    cx.stop_propagation();
                    return;
                }
                "v" if !mods.shift => {
                    self.state.update(cx, clipboard::paste_tracks_at_selection);
                    cx.stop_propagation();
                    return;
                }
                "i" if !mods.shift => {
                    let s = self.state.read(cx);
                    let track_ids = if !s.selected_track_ids().is_empty() {
                        s.selected_track_ids().to_vec()
                    } else if let Some(active) = s.active_track_id() {
                        vec![active]
                    } else {
                        Vec::new()
                    };
                    let worklist_id = s.active_worklist_id();
                    if !track_ids.is_empty() {
                        self.host.services().run_plugin_command(
                            "properties",
                            "view",
                            Invocation {
                                track_ids,
                                worklist_id,
                                arg: None,
                            },
                            cx,
                        );
                    }
                    cx.stop_propagation();
                    return;
                }
                "space" if !mods.shift => {
                    let target = {
                        let s = self.state.read(cx);
                        s.active_track_id()
                            .or_else(|| s.track_row_ids().first().copied())
                    };
                    if let Some(id) = target {
                        self.state.update(cx, |s, cx| {
                            select_track_with_mode(s, id, TrackSelectMode::Toggle, cx);
                        });
                    }
                    cx.stop_propagation();
                    return;
                }
                "y" if !mods.shift => {
                    self.state.update(cx, LibraryState::redo_playlist);
                    cx.stop_propagation();
                    return;
                }
                "z" if mods.shift => {
                    self.state.update(cx, LibraryState::redo_playlist);
                    cx.stop_propagation();
                    return;
                }
                "z" => {
                    let has_edit_batch = self.host.services().last_edit_batch_id(cx).is_some();
                    self.state.update(cx, |s, cx| {
                        if s.can_undo_playlist() {
                            s.undo_playlist(cx);
                        } else if has_edit_batch {
                            s.undo_last_edit_batch(cx);
                        }
                    });
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        if mods.alt && !cmd && matches!(key, "up" | "down") {
            let delta = if key == "up" { -1 } else { 1 };
            self.state
                .update(cx, |s, cx| move_selected_tracks_by(s, delta, cx));
            self.scroll_to_active(cx);
            cx.stop_propagation();
            return;
        }

        match key {
            "up" if !cmd => {
                self.state
                    .update(cx, |s, cx| move_selection_with_mode(s, -1, mods.shift, cx));
                self.scroll_to_active(cx);
                cx.stop_propagation();
            }
            "down" if !cmd => {
                self.state
                    .update(cx, |s, cx| move_selection_with_mode(s, 1, mods.shift, cx));
                self.scroll_to_active(cx);
                cx.stop_propagation();
            }
            "pageup" if !cmd => {
                self.state.update(cx, |s, cx| {
                    move_selection_with_mode(s, -PAGE_STEP_ROWS, mods.shift, cx);
                });
                self.scroll_to_active(cx);
                cx.stop_propagation();
            }
            "pagedown" if !cmd => {
                self.state.update(cx, |s, cx| {
                    move_selection_with_mode(s, PAGE_STEP_ROWS, mods.shift, cx);
                });
                self.scroll_to_active(cx);
                cx.stop_propagation();
            }
            "home" if !cmd => {
                let len = self.state.read(cx).track_row_ids().len() as isize;
                self.state.update(cx, |s, cx| {
                    move_selection_with_mode(s, -len, mods.shift, cx)
                });
                self.scroll_to_active(cx);
                cx.stop_propagation();
            }
            "end" if !cmd => {
                let len = self.state.read(cx).track_row_ids().len() as isize;
                self.state
                    .update(cx, |s, cx| move_selection_with_mode(s, len, mods.shift, cx));
                self.scroll_to_active(cx);
                cx.stop_propagation();
            }
            "space" if !mods.modified() => {
                playback::toggle_play_pause_or_active(self.state.read(cx));
                cx.stop_propagation();
            }
            "enter" if !mods.modified() => {
                if let Some(id) = self.state.read(cx).active_track_id() {
                    playback::play_or_toggle_track_by_id(self.state.read(cx), id);
                }
                cx.stop_propagation();
            }
            "f2" if !mods.modified() => {
                if let Some(id) = self.state.read(cx).active_track_id() {
                    let col = self
                        .focused_column
                        .filter(|c| inline_field_for_column(*c).is_some())
                        .unwrap_or(ColumnId::Title);
                    self.start_inline_edit(id, col, window, cx);
                }
                cx.stop_propagation();
            }
            "backspace" | "delete" if !cmd => {
                let ids = self.state.read(cx).selected_track_ids().to_vec();
                if !ids.is_empty() {
                    self.state.update(cx, |s, cx| {
                        s.remove_tracks_from_active_worklist(ids, cx);
                    });
                }
                cx.stop_propagation();
            }
            _ => {
                if !cmd
                    && !mods.alt
                    && let Some(ch) = ev.keystroke.key_char.as_deref()
                    && !ch.is_empty()
                    && ch.chars().all(|c| !c.is_control())
                {
                    self.handle_type_find(ch, cx);
                }
            }
        }
    }

    pub(super) fn handle_header_key(
        &mut self,
        col: Option<ColumnId>,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mods = ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();
        let rtl = self.host.services().is_rtl(cx);
        if is_context_key(ev) || (col.is_none() && matches!(key, "enter" | "space")) {
            let target = col
                .or_else(|| self.cached_widths.first().map(|(c, _)| *c))
                .unwrap_or(ColumnId::Title);
            let bounds = self.bounds.get();
            self.open_header_menu(
                target,
                Point::new(
                    bounds.left() + px(KEYBOARD_MENU_INSET_PX),
                    bounds.top() + px(super::header_height_px(window.rem_size())),
                ),
                cx,
            );
            cx.stop_propagation();
            return;
        }
        if matches!(key, "enter" | "space")
            && let Some(c) = col
        {
            self.state
                .update(cx, |s, cx| toggle_column_sort(s, c, mods.shift, cx));
            cx.stop_propagation();
            return;
        }
        if matches!(key, "left" | "right" | "home" | "end") {
            let idx = col.and_then(|c| self.cached_widths.iter().position(|(w, _)| *w == c));
            let next = match key {
                "home" => None,
                "end" => self.cached_widths.len().checked_sub(1),
                _ if (key == "right") != rtl => Some(idx.map_or(0, |i| i + 1)),
                _ => idx.and_then(|i| i.checked_sub(1)),
            };
            if let Some(next_idx) = next
                && let Some(&(next_col, _)) = self.cached_widths.get(next_idx)
            {
                self.focused_header = Some(next_col);
                let focus = self.header_focus_for(next_col, cx);
                window.focus(&focus, cx);
                cx.notify();
            } else {
                window.focus(&self.picker_focus, cx);
                cx.notify();
            }
            cx.stop_propagation();
        } else if key == "down" && !mods.shift && !mods.alt {
            window.focus(&self.row_focus, cx);
            cx.stop_propagation();
        }
    }

    pub(super) fn scroll_to_active(&self, cx: &gpui_kit::App) {
        let s = self.state.read(cx);
        if let Some(active) = s.active_track_id()
            && let Some(idx) = s.track_index(active)
        {
            self.vscroll.scroll_to_item(idx, ScrollStrategy::Nearest);
        }
    }

    fn handle_type_find(&mut self, ch: &str, cx: &mut Context<Self>) {
        let now = std::time::Instant::now();
        if self
            .type_find_at
            .is_some_and(|at| now.duration_since(at).as_millis() > TYPE_FIND_RESET_MS)
        {
            self.type_find_buf.clear();
        }
        self.type_find_at = Some(now);
        self.type_find_buf.push_str(&ch.to_lowercase());

        let (rows, active) = {
            let s = self.state.read(cx);
            (s.tracks().to_vec(), s.active_track_id())
        };
        let start = active
            .and_then(|id| rows.iter().position(|r| r.id == id))
            .unwrap_or(0);
        let titles: Vec<String> = rows
            .iter()
            .map(|r| r.title.as_deref().unwrap_or("").to_lowercase())
            .collect();
        let mut chars = self.type_find_buf.chars();
        let all_same_char = chars.next().is_some_and(|first| chars.all(|c| c == first));
        let found_idx =
            find_next_type_find_index(&titles, &self.type_find_buf, start as i64, all_same_char);
        if found_idx >= 0
            && let Some(found) = rows.get(found_idx as usize)
        {
            let id = found.id;
            self.state.update(cx, |s, cx| {
                select_track_with_mode(s, id, TrackSelectMode::Single, cx);
            });
            self.vscroll
                .scroll_to_item(found_idx as usize, ScrollStrategy::Nearest);
        }
    }
}
