//! Canvas stage adapter: projects `WorkspaceState` into `rv_ui_kit`'s Springboard and forwards
//! its events, keeping tiles at their minimum sizes with automatic overflow scroll below floor.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AnyView, App, Context, Entity, FocusHandle, IntoElement, Modifiers, ParentElement,
    Pixels, Render, ScrollHandle, SharedString, Size, Subscription, Window, div, px,
};
use rv_components::{
    ControlSize, EmptyDensity, EmptyState, MonoButton, MonoButtonVariant, Springboard,
    SpringboardCopy, SpringboardEvent, SpringboardItem, SpringboardState, SpringboardTabMeta,
    has_active_modal, has_active_popup,
};
use rv_core::{CanvasItem, CanvasResizeMode, Locale, WorkspaceState};
use rv_plugin_api::SurfaceKind;
use rv_ui_kit::theme::{MonoTheme, metrics};

use crate::plugins::PluginRegistry;
use crate::state::WorkbenchState;

use super::layout_slice::CanvasLayoutSlice;

const EMPTY_CARD_MAX_W: Pixels = px(440.);

#[derive(Clone, PartialEq)]
struct StageRenderKey {
    editing: bool,
    theme: MonoTheme,
    rtl: bool,
    locale: Locale,
    resize_mode: CanvasResizeMode,
    items: Vec<CanvasItem>,
    tabs: BTreeMap<String, (String, String, Option<String>)>,
}

impl StageRenderKey {
    fn from_state(state: &WorkbenchState) -> Self {
        let workspace = state.workspace();
        let tabs = workspace
            .tabs
            .iter()
            .map(|(id, tab)| {
                (
                    id.clone(),
                    (tab.plugin.clone(), tab.run_id.clone(), tab.title.clone()),
                )
            })
            .collect();
        Self {
            editing: state.is_editing_layout(),
            theme: state.mono_theme(),
            rtl: state.is_rtl(),
            locale: state.locale(),
            resize_mode: workspace.resize_mode,
            items: workspace.items.clone(),
            tabs,
        }
    }
}

/// Renders the active `WorkspaceState::items` canvas stage independently of `AppRootView`.
pub struct CanvasStageView {
    state: Entity<WorkbenchState>,
    canvas_layout: Entity<CanvasLayoutSlice>,
    scroll_handle: ScrollHandle,
    focus_handle: FocusHandle,
    card_focuses: HashMap<String, FocusHandle>,
    tab_focuses: HashMap<String, FocusHandle>,
    last_viewport: Option<Size<Pixels>>,
    last_render_key: Option<StageRenderKey>,
    _subs: Vec<Subscription>,
}

crate::impl_debug_non_exhaustive!(CanvasStageView, last_viewport);

impl CanvasStageView {
    pub fn new(
        state: Entity<WorkbenchState>,
        canvas_layout: Entity<CanvasLayoutSlice>,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_key = StageRenderKey::from_state(state.read(cx));
        let sub_state = cx.observe(&state, |this, state, cx| {
            let next = StageRenderKey::from_state(state.read(cx));
            if this.last_render_key.as_ref() != Some(&next) {
                this.last_render_key = Some(next);
                cx.notify();
            }
        });
        let sub_layout = cx.observe(&canvas_layout, |_, _, cx| cx.notify());
        Self {
            state,
            canvas_layout,
            scroll_handle: ScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            card_focuses: HashMap::new(),
            tab_focuses: HashMap::new(),
            last_viewport: None,
            last_render_key: Some(initial_key),
            _subs: vec![sub_state, sub_layout],
        }
    }

    #[cfg(test)]
    pub(crate) fn read_stage_renders(&self, cx: &App) -> usize {
        self.canvas_layout.read(cx).stage_renders_for_test()
    }

    fn sync_focus_handles(&mut self, items: &[SpringboardItem], cx: &mut Context<Self>) {
        self.card_focuses
            .retain(|id, _| items.iter().any(|item| item.id() == id));
        for item in items {
            self.card_focuses
                .entry(item.id().to_owned())
                .or_insert_with(|| cx.focus_handle());
            for tab_id in item.tab_ids() {
                self.tab_focuses
                    .entry(tab_id.clone())
                    .or_insert_with(|| cx.focus_handle());
            }
        }
        self.tab_focuses
            .retain(|tab_id, _| items.iter().any(|item| item.contains_tab(tab_id)));
    }

    fn sync_viewport_bounds(&mut self, window: &Window, cx: &mut Context<Self>) {
        let viewport = window.viewport_size();
        let menu_h = self.state.read(cx).in_window_menu_height();
        if self.last_viewport != Some(viewport)
            || (self.canvas_layout.read(cx).in_window_menu_height - menu_h).abs() > f32::EPSILON
        {
            self.last_viewport = Some(viewport);
            let workspace = self.state.read(cx).workspace().clone();
            let entries = PluginRegistry::global(cx).entry_map();
            self.canvas_layout.update(cx, |slice, _| {
                slice.note_viewport_size(viewport, menu_h, &workspace, Some(&entries));
            });
        }
    }

    fn tab_meta(
        &self,
        workspace: &WorkspaceState,
        cx: &App,
    ) -> HashMap<String, SpringboardTabMeta> {
        let registry = PluginRegistry::global(cx);
        let workbench = self.state.read(cx);
        workspace
            .tabs
            .iter()
            .map(|(id, tab)| {
                let entry = registry.entry(&tab.plugin);
                let title = tab.title.clone().map_or_else(
                    || {
                        entry.map_or_else(
                            || SharedString::from(tab.plugin.clone()),
                            |entry| SharedString::from(workbench.t(entry.manifest().name_key)),
                        )
                    },
                    SharedString::from,
                );
                let default_span = entry.map_or((8, 6), |entry| match entry.manifest().surface {
                    SurfaceKind::CanvasBlock { default_span } => default_span,
                    SurfaceKind::ToolWindow { .. } => (8, 6),
                });
                (
                    id.clone(),
                    SpringboardTabMeta {
                        id: id.clone(),
                        title,
                        default_span,
                    },
                )
            })
            .collect()
    }

    fn empty_state(&self, editing: bool, theme: MonoTheme, cx: &App) -> AnyElement {
        let empty_title = self.state.read(cx).t("shell.layout.emptyTitle");
        let empty_body = self.state.read(cx).t("shell.layout.emptyBody");
        let cta_label = self.state.read(cx).t(if editing {
            "shell.layout.addBlock"
        } else {
            "shell.layout.editLayout"
        });
        let state_cta = self.state.clone();
        let empty_card = EmptyState::new(
            "canvas-empty",
            IconName::LayoutGrid,
            empty_title,
            empty_body,
            theme,
        )
        .density(EmptyDensity::Panel)
        .action(
            MonoButton::new("canvas-empty-edit-cta", cta_label)
                .variant(MonoButtonVariant::Primary)
                .size(ControlSize::Large)
                .icon(if editing {
                    IconName::Plus
                } else {
                    IconName::Pencil
                })
                .on_press(move |_, cx| {
                    state_cta.update(cx, |s, cx| {
                        if s.is_editing_layout() {
                            s.open_block_palette(cx);
                        } else {
                            s.set_editing_layout(true, cx);
                        }
                    });
                })
                .build(&theme, cx),
        );
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(metrics::SPACE_24)
            .child(div().max_w(EMPTY_CARD_MAX_W).child(empty_card))
            .into_any_element()
    }
}

fn springboard_copy(locale: Locale) -> SpringboardCopy {
    SpringboardCopy {
        block_drag: Rc::new(move |name| {
            SharedString::from(rv_i18n::t_args(
                locale,
                "shell.layout.blockDrag",
                &[("name", name)],
            ))
        }),
        block_remove: Rc::new(move |name| {
            SharedString::from(rv_i18n::t_args(
                locale,
                "shell.layout.blockRemove",
                &[("name", name)],
            ))
        }),
        group_tab_list: SharedString::from(rv_i18n::t(locale, "shell.layout.group.tabList")),
        group_close_tab: SharedString::from(rv_i18n::t(locale, "shell.layout.group.closeTab")),
        group_ungroup: SharedString::from(rv_i18n::t(locale, "shell.layout.group.ungroup")),
    }
}

fn plain_click(modifiers: Modifiers) -> bool {
    !modifiers.shift && !modifiers.platform && !modifiers.control
}

fn handle_event(
    workbench: &Entity<WorkbenchState>,
    springboard: &Entity<SpringboardState>,
    editing: bool,
    event: SpringboardEvent,
    window: &mut Window,
    cx: &mut App,
) {
    match event {
        SpringboardEvent::CommitItems(items) => {
            if editing {
                let items: Vec<CanvasItem> = items.into_iter().map(CanvasItem::from).collect();
                workbench.update(cx, |state, cx| state.commit_canvas_items(items, cx));
            }
        }
        SpringboardEvent::ActivateTab(tab_id) => {
            workbench.update(cx, |state, cx| state.activate_canvas_tab(&tab_id, cx));
        }
        SpringboardEvent::RequestRemoveTab(tab_id) => {
            if editing {
                workbench.update(cx, |state, cx| state.request_remove_canvas_tab(tab_id, cx));
            }
        }
        SpringboardEvent::RequestUngroup(group_id) => {
            if editing {
                workbench.update(cx, |state, cx| state.ungroup_canvas_group(&group_id, cx));
            }
        }
        SpringboardEvent::SelectItem(selected) => {
            springboard.update(cx, |state, cx| state.set_selected_item(selected, cx));
        }
        SpringboardEvent::RequestExitEditMode => {
            workbench.update(cx, |state, cx| state.set_editing_layout(false, cx));
        }
        SpringboardEvent::BackgroundMouseDown { modifiers } => {
            springboard.update(cx, |state, cx| state.set_selected_item(None, cx));
            if plain_click(modifiers)
                && !has_active_popup(window, cx)
                && !has_active_modal(window, cx)
            {
                clear_track_selection(workbench, cx);
            }
        }
        SpringboardEvent::CardMouseDown {
            item_id,
            active_tab_id,
            modifiers,
        } => {
            springboard.update(cx, |state, cx| state.set_selected_item(Some(item_id), cx));
            let preserve_track_selection = workbench
                .read(cx)
                .workspace()
                .tabs
                .get(&active_tab_id)
                .is_some_and(|tab| matches!(tab.plugin.as_str(), "library" | "chat" | "player"));
            if !editing
                && !preserve_track_selection
                && plain_click(modifiers)
                && !has_active_popup(window, cx)
                && !has_active_modal(window, cx)
            {
                clear_track_selection(workbench, cx);
            }
        }
    }
}

fn clear_track_selection(workbench: &Entity<WorkbenchState>, cx: &mut App) {
    workbench.update(cx, |state, cx| {
        if !state.selected_track_ids().is_empty() {
            state.select_tracks(Vec::new(), cx);
        }
    });
}

impl Render for CanvasStageView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.canvas_layout
            .update(cx, |slice, _| slice.record_stage_render());
        self.sync_viewport_bounds(window, cx);
        self.canvas_layout
            .update(cx, |slice, cx| slice.flush_stage_bounds(cx));

        let (editing, theme, locale, workspace) = {
            let snapshot = self.state.read(cx);
            self.last_render_key = Some(StageRenderKey::from_state(snapshot));
            (
                snapshot.is_editing_layout(),
                snapshot.mono_theme(),
                snapshot.locale(),
                snapshot.workspace().clone(),
            )
        };

        let springboard = self.canvas_layout.read(cx).springboard().clone();
        let live_items = springboard.read(cx).live_items().to_vec();
        self.sync_focus_handles(&live_items, cx);

        let mut mounted_views: HashMap<String, AnyView> = HashMap::new();
        for item in &live_items {
            let tab_id = item.active_tab_id();
            if let Some(tab) = workspace.tabs.get(tab_id).cloned()
                && let Some(view) = WorkbenchState::ensure_tab_view(&self.state, &tab, window, cx)
            {
                mounted_views.insert(tab_id.to_owned(), view);
            }
        }
        if let Some(tear_tab_id) = springboard.read(cx).tear_off_tab().map(str::to_owned)
            && !mounted_views.contains_key(&tear_tab_id)
            && let Some(tab) = workspace.tabs.get(&tear_tab_id).cloned()
            && let Some(view) = WorkbenchState::ensure_tab_view(&self.state, &tab, window, cx)
        {
            mounted_views.insert(tear_tab_id, view);
        }

        let items: Vec<SpringboardItem> = workspace
            .items
            .iter()
            .cloned()
            .map(SpringboardItem::from)
            .collect();
        let tabs_meta = self.tab_meta(&workspace, cx);

        let workbench = self.state.clone();
        let selection = springboard.clone();
        let on_event: Rc<dyn Fn(SpringboardEvent, &mut Window, &mut App)> =
            Rc::new(move |event, window, cx| {
                handle_event(&workbench, &selection, editing, event, window, cx);
            });

        let empty = live_items
            .is_empty()
            .then(|| self.empty_state(editing, theme, cx));

        let springboard_element = Springboard::new(
            springboard,
            items,
            tabs_meta,
            self.focus_handle.clone(),
            springboard_copy(locale),
            theme,
            on_event,
        )
        .scroll_handle(self.scroll_handle.clone())
        .mounted_views(mounted_views)
        .card_focuses(self.card_focuses.clone())
        .tab_focuses(self.tab_focuses.clone());
        match empty {
            Some(empty) => springboard_element.empty_state(empty),
            None => springboard_element,
        }
    }
}
