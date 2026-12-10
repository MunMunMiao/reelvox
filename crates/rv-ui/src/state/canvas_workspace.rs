//! ShellRoute, Welcome walkthrough transitions, and `48x32` / `192x128` modular canvas workspace ops
//! on [`WorkbenchState`].

use std::time::Instant;

use gpui_kit::Context;
use rv_core::{
    CanvasItem, CanvasResizeMode, CanvasSizePx, LayoutPresetId, MIN_STAGE_HEIGHT, MIN_STAGE_WIDTH,
    TabRecord, WorkspaceState, compact_to_follow_grid, extract_from_group,
};
use rv_plugin_api::{HostEvent, Invocation, LaunchPlan, ReopenAction, SurfaceKind};
use rv_ui_kit::components::ToastTone;
use uuid::Uuid;

use super::settings_writes::SettingsOp;
use super::{ShellRoute, WorkbenchState};
use crate::canvas::{CanvasLayoutSlice, plugin_min_size_in_map};
use crate::plugins::PluginRegistry;

pub(crate) fn sanitize_workspace(
    mut workspace: WorkspaceState,
    registry: &PluginRegistry,
) -> WorkspaceState {
    use std::collections::HashSet;

    let mut placed_order = Vec::new();
    let mut seen_placed = HashSet::new();
    for item in &workspace.items {
        for tab_id in item.tab_ids() {
            if seen_placed.insert(tab_id.clone()) {
                placed_order.push(tab_id.clone());
            }
        }
    }

    let mut kept_tabs = std::collections::BTreeMap::new();
    let mut seen_runs: HashSet<(String, String)> = HashSet::new();
    for tab_id in placed_order {
        if let Some(tab) = workspace.tabs.remove(&tab_id)
            && tab.id == tab_id
            && !tab.run_id.is_empty()
            && registry.entry(&tab.plugin).is_some()
            && seen_runs.insert((tab.plugin.clone(), tab.run_id.clone()))
        {
            kept_tabs.insert(tab_id, tab);
        }
    }
    workspace.tabs = kept_tabs;

    let mut assigned = HashSet::new();
    let mut cleaned_items = Vec::with_capacity(workspace.items.len());
    for item in std::mem::take(&mut workspace.items) {
        match item {
            CanvasItem::Block { id, tab_id, rect } => {
                if workspace.tabs.contains_key(&tab_id) && assigned.insert(tab_id.clone()) {
                    cleaned_items.push(CanvasItem::Block { id, tab_id, rect });
                }
            }
            CanvasItem::Group {
                id,
                tab_ids,
                active_tab_id,
                rect,
            } => {
                let remaining: Vec<String> = tab_ids
                    .into_iter()
                    .filter(|tab_id| {
                        workspace.tabs.contains_key(tab_id) && assigned.insert(tab_id.clone())
                    })
                    .collect();
                match remaining.len() {
                    0 => {}
                    1 => cleaned_items.push(CanvasItem::Block {
                        id,
                        tab_id: remaining[0].clone(),
                        rect,
                    }),
                    _ => {
                        let active = if remaining.contains(&active_tab_id) {
                            active_tab_id
                        } else {
                            remaining[0].clone()
                        };
                        cleaned_items.push(CanvasItem::Group {
                            id,
                            tab_ids: remaining,
                            active_tab_id: active,
                            rect,
                        });
                    }
                }
            }
        }
    }
    workspace.items = cleaned_items;
    workspace.normalize();
    workspace
}

fn strip_tabs_from_items(items: Vec<CanvasItem>, targets: &[String]) -> Vec<CanvasItem> {
    let mut kept = Vec::with_capacity(items.len());
    for item in items {
        match item {
            CanvasItem::Block { id, tab_id, rect } => {
                if !targets.iter().any(|t| t == &tab_id) {
                    kept.push(CanvasItem::Block { id, tab_id, rect });
                }
            }
            CanvasItem::Group {
                id,
                tab_ids,
                active_tab_id,
                rect,
            } => {
                let remaining: Vec<String> = tab_ids
                    .into_iter()
                    .filter(|tab_id| !targets.iter().any(|t| t == tab_id))
                    .collect();
                match remaining.len() {
                    0 => {}
                    1 => kept.push(CanvasItem::Block {
                        id,
                        tab_id: remaining[0].clone(),
                        rect,
                    }),
                    _ => {
                        let active = if remaining.contains(&active_tab_id) {
                            active_tab_id
                        } else {
                            remaining[0].clone()
                        };
                        kept.push(CanvasItem::Group {
                            id,
                            tab_ids: remaining,
                            active_tab_id: active,
                            rect,
                        });
                    }
                }
            }
        }
    }
    kept
}

impl WorkbenchState {
    pub fn workspace(&self) -> &WorkspaceState {
        &self.workspace
    }

    pub fn shell_route(&self) -> ShellRoute {
        self.shell_route
    }

    pub fn is_welcome_active(&self) -> bool {
        matches!(self.shell_route, ShellRoute::Welcome)
    }

    pub fn is_editing_layout(&self) -> bool {
        matches!(
            self.shell_route,
            ShellRoute::Workbench {
                editing_layout: true
            }
        )
    }

    pub fn has_persisted_workspace(&self) -> bool {
        self.has_persisted_workspace
    }

    pub fn welcome_step(&self) -> u8 {
        self.welcome_step
    }

    pub fn set_welcome_step(&mut self, step: u8, cx: &mut Context<Self>) {
        self.welcome_step = step.clamp(1, 2);
        cx.notify();
    }

    pub fn welcome_preset(&self) -> LayoutPresetId {
        self.welcome_preset
    }

    pub fn set_welcome_preset(&mut self, preset: LayoutPresetId, cx: &mut Context<Self>) {
        self.welcome_preset = preset;
        cx.notify();
    }

    pub fn complete_welcome_preset(&mut self, preset: LayoutPresetId, cx: &mut Context<Self>) {
        self.welcome_preset = preset;
        self.has_persisted_workspace = true;
        let editing = preset == LayoutPresetId::Blank;
        self.apply_layout_preset_inner(preset, editing, cx);
        self.settings_sync.workspace_dirty = true;
        self.enqueue_settings_write(SettingsOp::Workspace, None, cx);
    }

    pub fn skip_welcome(&mut self, cx: &mut Context<Self>) {
        if !self.has_persisted_workspace {
            self.complete_welcome_preset(LayoutPresetId::ClassicWorkbench, cx);
            return;
        }
        self.shell_route = ShellRoute::Workbench {
            editing_layout: false,
        };
        self.canvas_layout
            .update(cx, |slice, cx| slice.set_editing(false, cx));
        self.reconcile_tab_visibility(Instant::now(), cx);
        self.reapply_appearance(cx);
        cx.notify();
    }

    pub fn open_welcome_walkthrough(&mut self, cx: &mut Context<Self>) {
        self.welcome_step = 1;
        self.block_palette_open = false;
        self.presets_popover_open = false;
        self.shell_route = ShellRoute::Welcome;
        self.canvas_layout
            .update(cx, |slice, cx| slice.set_editing(false, cx));
        self.reconcile_tab_visibility(Instant::now(), cx);
        self.reapply_appearance(cx);
        cx.notify();
    }

    pub fn is_entry_mounted(&self, entry_id: &str) -> bool {
        !self.is_welcome_active()
            && self
                .workspace
                .tabs
                .values()
                .any(|tab| tab.plugin == entry_id)
    }

    pub fn block_palette_open(&self) -> bool {
        self.block_palette_open
    }

    pub fn set_block_palette_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.block_palette_open != open {
            self.block_palette_open = open;
            if open {
                self.presets_popover_open = false;
            }
            cx.notify();
        }
    }

    pub fn open_block_palette(&mut self, cx: &mut Context<Self>) {
        if !self.is_editing_layout() {
            self.set_editing_layout(true, cx);
        }
        self.set_block_palette_open(true, cx);
    }

    pub fn presets_popover_open(&self) -> bool {
        self.presets_popover_open
    }

    pub fn set_presets_popover_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.presets_popover_open != open {
            self.presets_popover_open = open;
            if open {
                self.block_palette_open = false;
            }
            cx.notify();
        }
    }

    pub fn set_editing_layout(&mut self, editing: bool, cx: &mut Context<Self>) {
        if self.is_welcome_active() {
            return;
        }
        if self.is_editing_layout() == editing {
            return;
        }
        self.shell_route = ShellRoute::Workbench {
            editing_layout: editing,
        };
        if !editing {
            self.block_palette_open = false;
            self.presets_popover_open = false;
            CanvasLayoutSlice::cancel_interaction(&self.canvas_layout, cx);
        }
        self.canvas_layout
            .update(cx, |slice, cx| slice.set_editing(editing, cx));
        self.reapply_appearance(cx);
        cx.notify();
    }

    pub fn toggle_edit_layout(&mut self, cx: &mut Context<Self>) {
        if self.is_welcome_active() {
            return;
        }
        let next = !self.is_editing_layout();
        self.set_editing_layout(next, cx);
    }

    pub fn toggle_canvas_resize_mode(&mut self, cx: &mut Context<Self>) {
        if self.is_welcome_active() {
            return;
        }
        let entries = PluginRegistry::global(cx).entry_map();
        match self.workspace.resize_mode {
            CanvasResizeMode::FollowNoOverflow => {
                let live_stage = self.canvas_layout.read(cx).live_stage_px;
                self.workspace.resize_mode = CanvasResizeMode::FixedScroll;
                self.workspace.fixed_canvas_size = Some(CanvasSizePx {
                    width: live_stage.width.max(MIN_STAGE_WIDTH),
                    height: live_stage.height.max(MIN_STAGE_HEIGHT),
                });
                self.publish_workspace(cx);
            }
            CanvasResizeMode::FixedScroll => {
                let viewport_stage = self.canvas_layout.read(cx).viewport_stage_px();
                let compacted = compact_to_follow_grid(
                    &self.workspace.items,
                    &self.workspace.tabs,
                    viewport_stage,
                    |plugin, span| plugin_min_size_in_map(&entries, plugin, span),
                );
                if let Some(items) = compacted {
                    self.workspace.resize_mode = CanvasResizeMode::FollowNoOverflow;
                    self.workspace.fixed_canvas_size = None;
                    self.workspace.items = items;
                    self.publish_workspace(cx);
                } else {
                    self.push_toast(self.t("shell.layout.blockedResize"), ToastTone::Warn, cx);
                }
            }
        }
    }

    pub fn apply_layout_preset(&mut self, preset: LayoutPresetId, cx: &mut Context<Self>) {
        let editing = preset == LayoutPresetId::Blank;
        self.has_persisted_workspace = true;
        self.apply_layout_preset_inner(preset, editing, cx);
    }

    pub fn reset_workspace_layout(&mut self, cx: &mut Context<Self>) {
        if self.is_welcome_active() {
            return;
        }
        self.has_persisted_workspace = true;
        self.apply_layout_preset_inner(LayoutPresetId::ClassicWorkbench, false, cx);
    }

    fn apply_layout_preset_inner(
        &mut self,
        preset: LayoutPresetId,
        editing: bool,
        cx: &mut Context<Self>,
    ) {
        self.block_palette_open = false;
        self.presets_popover_open = false;
        self.shell_route = ShellRoute::Workbench {
            editing_layout: editing,
        };
        self.canvas_layout
            .update(cx, |slice, cx| slice.set_editing(editing, cx));
        let active_worklist_id = self.active_worklist_id();
        let main_bounds = self.workspace.main_window_bounds.clone();
        let mut next = WorkspaceState::from_preset(preset);
        next.active_worklist_id = active_worklist_id;
        next.main_window_bounds = main_bounds;
        let registry = PluginRegistry::global(cx);
        let next = sanitize_workspace(next, registry);
        self.publish_workspace_snapshot(next, cx);
        self.reapply_appearance(cx);
    }

    pub(crate) fn canvas_layout(&self) -> &gpui_kit::Entity<CanvasLayoutSlice> {
        &self.canvas_layout
    }

    pub(crate) fn allocate_canvas_item_id(&mut self) -> String {
        let mut seq = self.canvas_item_seq;
        loop {
            seq = seq.saturating_add(1);
            let candidate = format!("item-{seq}");
            if !self
                .workspace
                .items
                .iter()
                .any(|item| item.id() == candidate)
            {
                self.canvas_item_seq = seq;
                return candidate;
            }
        }
    }

    pub(crate) fn allocate_tab_id(&self, plugin: &str) -> String {
        let mut id = format!("{plugin}:{}", Uuid::new_v4().simple());
        while self.workspace.tabs.contains_key(&id) || self.tool_window_id_for_tab(&id).is_some() {
            id = format!("{plugin}:{}", Uuid::new_v4().simple());
        }
        id
    }

    pub fn commit_canvas_items(&mut self, items: Vec<CanvasItem>, cx: &mut Context<Self>) {
        self.workspace.items = items;
        self.workspace.normalize();
        let next_tabs = self.workspace.tabs.clone();
        self.retire_removed_canvas_tabs(&next_tabs, cx);
        self.publish_workspace(cx);
        self.reapply_appearance(cx);
    }

    pub(super) fn retire_removed_canvas_tabs(
        &mut self,
        next_tabs: &std::collections::BTreeMap<String, TabRecord>,
        cx: &mut Context<Self>,
    ) {
        let removed: Vec<String> = self
            .workspace
            .tabs
            .keys()
            .filter(|id| !next_tabs.contains_key(*id))
            .cloned()
            .collect();
        for tab_id in removed {
            self.retire_tab_runtime(&tab_id, cx);
            self.plugin_services.emit(
                HostEvent::TabClosed {
                    tab_id: tab_id.into(),
                },
                cx,
            );
        }
    }

    pub(super) fn retire_tab_runtime(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        for task in self.tab_runtime.retire_tab(tab_id) {
            task.cancel();
        }
        self.sync_quit_guard(cx);
    }

    pub fn activate_canvas_tab(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let mut changed = false;
        let mut target_item_id = None;
        for item in &mut self.workspace.items {
            if item.contains_tab(tab_id) {
                target_item_id = Some(item.id().to_owned());
            }
            if let CanvasItem::Group {
                tab_ids,
                active_tab_id,
                ..
            } = item
                && tab_ids.iter().any(|candidate| candidate == tab_id)
                && active_tab_id != tab_id
            {
                *active_tab_id = tab_id.to_owned();
                changed = true;
            }
        }
        if let Some(item_id) = target_item_id
            && self.canvas_layout.read(cx).selected_item_id.as_deref() != Some(item_id.as_str())
        {
            self.canvas_layout.update(cx, |slice, cx| {
                slice.set_selected_item_id(Some(item_id), cx)
            });
        }
        if changed {
            self.publish_workspace(cx);
            self.reconcile_tab_visibility(Instant::now(), cx);
        }
    }

    pub fn close_canvas_tabs_by_id(&mut self, targets: &[String], cx: &mut Context<Self>) {
        if targets.is_empty() {
            return;
        }
        let items = std::mem::take(&mut self.workspace.items);
        self.workspace.items = strip_tabs_from_items(items, targets);
        for id in targets {
            if self.workspace.tabs.remove(id).is_some() {
                self.retire_tab_runtime(id, cx);
                self.plugin_services.emit(
                    HostEvent::TabClosed {
                        tab_id: id.clone().into(),
                    },
                    cx,
                );
            }
        }
        self.workspace.normalize();
        self.publish_workspace(cx);
        self.reconcile_tab_visibility(Instant::now(), cx);
        self.reapply_appearance(cx);
    }

    pub fn ungroup_canvas_group(&mut self, group_id: &str, cx: &mut Context<Self>) {
        let Some(CanvasItem::Group { tab_ids, .. }) = self
            .workspace
            .items
            .iter()
            .find(|item| item.id() == group_id)
            .cloned()
        else {
            return;
        };
        if tab_ids.len() < 2 {
            self.workspace.normalize();
            self.publish_workspace(cx);
            return;
        }
        let entries = PluginRegistry::global(cx).entry_map();
        let stage_px = self.canvas_layout.read(cx).live_stage_px;
        let mut work = self.workspace.items.clone();
        for tab_id in tab_ids.into_iter().skip(1) {
            let new_item_id = self.allocate_canvas_item_id();
            let default_span = self
                .workspace
                .tabs
                .get(&tab_id)
                .and_then(|tab| entries.get(tab.plugin.as_str()))
                .map(|entry| match entry.manifest().surface {
                    SurfaceKind::CanvasBlock { default_span } => default_span,
                    SurfaceKind::ToolWindow { .. } => (8, 6),
                })
                .unwrap_or((8, 6));
            let Some(next) = extract_from_group(
                &work,
                &self.workspace.tabs,
                group_id,
                &tab_id,
                new_item_id,
                default_span,
                self.workspace.resize_mode,
                stage_px,
                |plugin, span| plugin_min_size_in_map(&entries, plugin, span),
            ) else {
                self.push_toast(self.t("shell.layout.blockedResize"), ToastTone::Warn, cx);
                return;
            };
            work = next;
        }
        self.commit_canvas_items(work, cx);
    }

    pub fn add_canvas_block(
        &mut self,
        entry_id: &'static str,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let registry = PluginRegistry::global(cx);
        let entry = registry.entry(entry_id)?.clone();
        let host = self.plugin_host(None);
        let plan = entry.plan_default(&host, cx)?;
        self.open_canvas_block(entry_id, plan, None, None, cx)
    }

    pub fn focus_or_place_canvas_entry(
        &mut self,
        entry_id: &'static str,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        if let Some(existing) = self
            .workspace
            .tabs
            .values()
            .find(|tab| tab.plugin == entry_id)
            .map(|tab| tab.id.clone())
        {
            self.focus_existing_tab(existing.clone(), cx);
            return Some(existing);
        }
        self.add_canvas_block(entry_id, cx)
    }

    pub(super) fn open_canvas_block(
        &mut self,
        entry_id: &'static str,
        plan: LaunchPlan,
        command_id: Option<&str>,
        invocation: Option<&Invocation>,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        if let Some(existing) = self
            .workspace
            .find_tab_by_run_id(entry_id, &plan.run_id)
            .cloned()
        {
            return Some(self.reopen_canvas_tab(existing, plan, command_id, invocation, cx));
        }

        let registry = PluginRegistry::global(cx);
        let entry = registry.entry(entry_id)?.clone();
        let default_span = match entry.manifest().surface {
            SurfaceKind::CanvasBlock { default_span } => default_span,
            SurfaceKind::ToolWindow { .. } => (8, 6),
        };
        let tab_id = self.allocate_tab_id(entry_id);
        let new_item_id = self.allocate_canvas_item_id();
        let record = TabRecord {
            id: tab_id.clone(),
            plugin: entry_id.to_owned(),
            run_id: plan.run_id,
            title: plan.title,
            state: plan.state,
        };

        let mut next_tabs = self.workspace.tabs.clone();
        next_tabs.insert(tab_id.clone(), record.clone());
        let placement_id = new_item_id.clone();
        let placed = self.canvas_layout.read(cx).auto_place_span(
            &self.workspace.items,
            &next_tabs,
            new_item_id,
            tab_id.clone(),
            default_span,
            registry,
        );
        let Some(next_items) = placed else {
            let name = self.t(entry.manifest().name_key);
            let msg = self.t_args("shell.layout.saturated", &[("name", name.as_str())]);
            self.push_toast(msg, ToastTone::Warn, cx);
            self.reapply_appearance(cx);
            cx.notify();
            return None;
        };

        self.workspace.tabs.insert(tab_id.clone(), record);
        self.workspace.items = next_items;
        self.workspace.normalize();
        self.block_palette_open = false;
        self.canvas_layout.update(cx, |slice, cx| {
            slice.set_selected_item_id(Some(placement_id), cx)
        });
        self.publish_workspace(cx);
        self.reconcile_tab_visibility(Instant::now(), cx);
        self.reapply_appearance(cx);
        Some(tab_id)
    }

    fn reopen_canvas_tab(
        &mut self,
        existing: TabRecord,
        plan: LaunchPlan,
        command_id: Option<&str>,
        invocation: Option<&Invocation>,
        cx: &mut Context<Self>,
    ) -> String {
        let Some(entry) = PluginRegistry::global(cx).entry(&existing.plugin).cloned() else {
            return existing.id;
        };
        let tab_id: gpui_kit::SharedString = existing.id.clone().into();
        let action = self.with_host_write_queue(Some(tab_id), cx, |host, cx| {
            entry.on_reopen(&existing, command_id, invocation, &plan, host, cx)
        });
        match action {
            ReopenAction::Focus | ReopenAction::Stay => {}
        }
        self.focus_existing_tab(existing.id.clone(), cx);
        existing.id
    }

    pub fn focus_existing_tab(&mut self, tab_id: String, cx: &mut Context<Self>) {
        if let Some(window_id) = self.tool_window_id_for_tab(&tab_id) {
            if let Some(record) = self.tool_windows.get(&window_id).cloned() {
                let title = self.tab_title(&record.tab, cx);
                let _ = self.app.open_tool_window(&rv_core::OpenToolWindowInput {
                    window_id,
                    tab_id,
                    title,
                    bounds: record.bounds,
                });
                self.schedule_window_reconcile(cx);
            }
            return;
        }
        self.activate_canvas_tab(&tab_id, cx);
        if let Some(item_id) = self
            .workspace
            .items
            .iter()
            .find(|item| item.contains_tab(&tab_id))
            .map(|item| item.id().to_owned())
        {
            self.canvas_layout.update(cx, |slice, cx| {
                slice.set_selected_item_id(Some(item_id), cx)
            });
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn focused_canvas_tab(&self, cx: &gpui_kit::App) -> Option<&TabRecord> {
        let selected = self.canvas_layout.read(cx).selected_item_id.as_deref()?;
        let item = self
            .workspace
            .items
            .iter()
            .find(|item| item.id() == selected)?;
        self.workspace.tabs.get(item.active_tab_id())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn active_canvas_tab_for_plugin(
        &self,
        plugin: &str,
        cx: &gpui_kit::App,
    ) -> Option<&TabRecord> {
        if let Some(focused) = self.focused_canvas_tab(cx)
            && focused.plugin == plugin
        {
            return Some(focused);
        }
        self.workspace.items.iter().find_map(|item| {
            let tab = self.workspace.tabs.get(item.active_tab_id())?;
            (tab.plugin == plugin).then_some(tab)
        })
    }
}
