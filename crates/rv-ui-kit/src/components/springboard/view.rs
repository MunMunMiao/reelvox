//! [`Springboard`] renderer: spring-animated tiles, six-layer drag stacking, and the merge ring.

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::{
    AnyElement, AnyView, App, Entity, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, RenderOnce, ScrollHandle, SharedString, StatefulInteractiveElement,
    Styled, Window, div, px,
};
use rv_core::CanvasResizeMode;
use rv_core::{
    GRID_COLS, GRID_ROWS, GridRect, MAX_SCROLL_GRID_COLS, MAX_SCROLL_GRID_ROWS, StageTrackLayout,
};

use crate::components::SurfaceCard;
use crate::elevation;
use crate::motion;
use crate::theme::{MonoTheme, metrics};
use rv_core::ElevationLevel;

use super::intent::VisualRect;
use super::model::{SpringboardCopy, SpringboardEvent, SpringboardItem, SpringboardTabMeta};
use super::state::{MergeHud, SpringboardState};
use super::tile_chrome::{self, TileChromeCtx};

const DRAGGED_OPACITY: f32 = 0.75;
const MERGING_OPACITY: f32 = 0.50;
const GUIDE_OPACITY: f32 = 0.28;

fn visual_rect_for(
    track_layout: &StageTrackLayout,
    rtl: bool,
    stage_w: f32,
    rect: GridRect,
) -> VisualRect {
    let (x, y, w, h) = track_layout.rect_pixel_bounds(rect);
    VisualRect {
        x: if rtl { stage_w - x - w } else { x },
        y,
        w,
        h,
    }
}

/// The reusable iOS Springboard grid renderer.
#[derive(IntoElement)]
pub struct Springboard {
    state: Entity<SpringboardState>,
    items: Vec<SpringboardItem>,
    tabs_meta: HashMap<String, SpringboardTabMeta>,
    mounted_views: HashMap<String, AnyView>,
    card_focuses: HashMap<String, FocusHandle>,
    tab_focuses: HashMap<String, FocusHandle>,
    stage_focus: FocusHandle,
    scroll_handle: Option<ScrollHandle>,
    empty_state: Option<AnyElement>,
    copy: SpringboardCopy,
    theme: MonoTheme,
    on_event: Rc<dyn Fn(SpringboardEvent, &mut Window, &mut App)>,
}

impl std::fmt::Debug for Springboard {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Springboard")
            .field("items", &self.items.len())
            .field("tabs", &self.tabs_meta.len())
            .finish_non_exhaustive()
    }
}

impl Springboard {
    /// Builds a renderer for `state`.
    pub fn new(
        state: Entity<SpringboardState>,
        items: Vec<SpringboardItem>,
        tabs_meta: HashMap<String, SpringboardTabMeta>,
        stage_focus: FocusHandle,
        copy: SpringboardCopy,
        theme: MonoTheme,
        on_event: Rc<dyn Fn(SpringboardEvent, &mut Window, &mut App)>,
    ) -> Self {
        Self {
            state,
            items,
            tabs_meta,
            mounted_views: HashMap::new(),
            card_focuses: HashMap::new(),
            tab_focuses: HashMap::new(),
            stage_focus,
            scroll_handle: None,
            empty_state: None,
            copy,
            theme,
            on_event,
        }
    }

    /// Scroll handle used when `scaling_mode == CanvasResizeMode::FixedScroll`.
    pub fn scroll_handle(mut self, handle: ScrollHandle) -> Self {
        self.scroll_handle = Some(handle);
        self
    }

    /// Optional empty-state overlay shown inside `canvas-stage-surface` when `items` is empty.
    pub fn empty_state(mut self, element: impl IntoElement) -> Self {
        self.empty_state = Some(element.into_any_element());
        self
    }

    /// Mounted plugin bodies keyed by tab id.
    pub fn mounted_views(mut self, views: HashMap<String, AnyView>) -> Self {
        self.mounted_views = views;
        self
    }

    /// Focus handles for tile/group roots.
    pub fn card_focuses(mut self, focuses: HashMap<String, FocusHandle>) -> Self {
        self.card_focuses = focuses;
        self
    }

    /// Focus handles for group tab chips.
    pub fn tab_focuses(mut self, focuses: HashMap<String, FocusHandle>) -> Self {
        self.tab_focuses = focuses;
        self
    }

    fn chrome_ctx<'a>(
        &'a self,
        item: &'a SpringboardItem,
        editing: bool,
        body_view: Option<AnyView>,
    ) -> TileChromeCtx<'a> {
        TileChromeCtx {
            state: &self.state,
            item,
            tabs: &self.tabs_meta,
            editing,
            theme: &self.theme,
            copy: &self.copy,
            body_view,
            tab_focuses: &self.tab_focuses,
            on_event: &self.on_event,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the card builder threads layout, chrome, focus and event routing for one item"
    )]
    fn render_card(
        &self,
        item: &SpringboardItem,
        rect: VisualRect,
        editing: bool,
        selected: bool,
        merge_target: bool,
        lifted: Option<f32>,
        body_view: Option<AnyView>,
        window: &Window,
        cx: &mut App,
    ) -> AnyElement {
        let theme = &self.theme;
        let root_id: SharedString = match item {
            SpringboardItem::Tile { id, .. } => format!("canvas-block-{id}").into(),
            SpringboardItem::Group { id, .. } => format!("canvas-group-{id}").into(),
        };
        let border = if merge_target {
            theme.accent
        } else if selected && editing {
            theme.focus
        } else if editing {
            theme.border_strong
        } else {
            theme.card_border
        };
        let card_focus = self.card_focuses.get(item.id());
        let ctx = self.chrome_ctx(item, editing, body_view);
        let contents = match item {
            SpringboardItem::Tile { .. } => tile_chrome::render_tile_contents(&ctx, cx),
            SpringboardItem::Group { .. } => tile_chrome::render_group_contents(&ctx, window, cx),
        };
        let mut card = SurfaceCard::stage(*theme)
            .id(root_id)
            .border_override(border)
            .absolute()
            .left(px(rect.x))
            .top(px(rect.y))
            .w(px(rect.w.max(1.0)))
            .h(px(rect.h.max(1.0)))
            .overflow_hidden()
            .flex()
            .flex_col();
        if let Some(focus) = card_focus {
            card = card.track_focus(focus);
        }
        if let Some(opacity) = lifted {
            card = card
                .opacity(opacity)
                .shadow(elevation::elevation_shadows(ElevationLevel::Popover, theme));
        }
        let item_id = item.id().to_owned();
        let active_tab_id = item.active_tab_id().to_owned();
        let on_event = self.on_event.clone();
        let mut card = card
            .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                cx.stop_propagation();
                on_event(
                    SpringboardEvent::CardMouseDown {
                        item_id: item_id.clone(),
                        active_tab_id: active_tab_id.clone(),
                        modifiers: ev.modifiers,
                    },
                    window,
                    cx,
                );
            })
            .child(contents);
        if editing {
            card = card.children(tile_chrome::render_resize_handles(
                &self.state,
                item.id(),
                theme,
            ));
        }
        card.into_any_element()
    }

    fn render_guides(
        &self,
        track_layout: &StageTrackLayout,
        editing: bool,
        scaling_mode: CanvasResizeMode,
    ) -> Option<AnyElement> {
        if !editing {
            return None;
        }
        let theme = &self.theme;
        let guide_color = theme.border_strong.opacity(GUIDE_OPACITY);
        let (cols, rows) = grid_bounds(scaling_mode);
        let (_, _, full_w, _) = track_layout.rect_pixel_bounds(GridRect::new(0, 0, cols, 1));
        let (_, _, _, full_h) = track_layout.rect_pixel_bounds(GridRect::new(0, 0, 1, rows));
        let (pad_x, pad_y, _, _) = track_layout.rect_pixel_bounds(GridRect::new(0, 0, 1, 1));

        let col_strips = (0..cols).map(move |col| {
            let (x, _, w, _) = track_layout.rect_pixel_bounds(GridRect::new(col, 0, 1, 1));
            div()
                .absolute()
                .left(px(x))
                .top(px(pad_y))
                .w(px(w.max(1.0)))
                .h(px(full_h.max(1.0)))
                .border_l(px(1.))
                .border_r(px(1.))
                .border_color(guide_color)
        });
        let row_strips = (0..rows).map(move |row| {
            let (_, y, _, h) = track_layout.rect_pixel_bounds(GridRect::new(0, row, 1, 1));
            div()
                .absolute()
                .left(px(pad_x))
                .top(px(y))
                .w(px(full_w.max(1.0)))
                .h(px(h.max(1.0)))
                .border_t(px(1.))
                .border_b(px(1.))
                .border_color(guide_color)
        });

        Some(
            div()
                .id("canvas-grid-guides")
                .test_support()
                .absolute()
                .inset_0()
                .children(col_strips)
                .children(row_strips)
                .into_any_element(),
        )
    }
}

fn grid_bounds(scaling_mode: CanvasResizeMode) -> (u16, u16) {
    match scaling_mode {
        CanvasResizeMode::FollowNoOverflow => (GRID_COLS, GRID_ROWS),
        CanvasResizeMode::FixedScroll => {
            (MAX_SCROLL_GRID_COLS.min(96), MAX_SCROLL_GRID_ROWS.min(64))
        }
    }
}

/// Kept as a named helper so the renderer's `RenderOnce` body stays under the line ceiling.
fn render_springboard(
    mut springboard: Springboard,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let state = springboard.state.clone();
    let items = springboard.items.clone();
    if state.read(cx).items() != items.as_slice() {
        state.update(cx, |state, cx| state.sync_items(items, cx));
    }

    let config = state.read(cx).config();
    let editing = config.editing;
    let rtl = config.rtl;
    let theme = springboard.theme;
    let track_layout = state.read(cx).live_track_layout();
    let live_items = state.read(cx).live_items().to_vec();
    let stage_px = state.read(cx).live_stage_px();
    let stage_w = stage_px.width as f32;
    let stage_h = stage_px.height as f32;
    let selected = state.read(cx).selected_item_id().map(str::to_owned);
    let lifted_rect = state.read(cx).lifted_rect();
    let lifted_id = state.read(cx).lifted_item_id().map(str::to_owned);
    let tear_tab = state.read(cx).tear_off_tab().map(str::to_owned);
    let merge_hud = state.read(cx).merge_hud();
    let active = state.read(cx).active_interaction();
    let preview_id = state.read(cx).active_preview_item_id().map(str::to_owned);
    let viewport_epoch = state.read(cx).viewport_epoch();

    let spring = motion::spring_panel();
    let mut visual_rects: HashMap<String, VisualRect> = HashMap::new();
    let mut resting: Vec<AnyElement> = Vec::new();

    for item in &live_items {
        if lifted_id.as_deref() == Some(item.id())
            || (tear_tab.is_some() && preview_id.as_deref() == Some(item.id()))
        {
            continue;
        }
        let target = visual_rect_for(&track_layout, rtl, stage_w, item.rect());
        let id = item.id().to_owned();
        let sampled = VisualRect {
            x: motion::sample_spring(
                (
                    SharedString::from(format!("sb-x-{viewport_epoch}-{id}")),
                    "x",
                ),
                target.x,
                spring,
                window,
                cx,
            ),
            y: motion::sample_spring(
                (
                    SharedString::from(format!("sb-y-{viewport_epoch}-{id}")),
                    "y",
                ),
                target.y,
                spring,
                window,
                cx,
            ),
            w: motion::sample_spring(
                (
                    SharedString::from(format!("sb-w-{viewport_epoch}-{id}")),
                    "w",
                ),
                target.w,
                spring,
                window,
                cx,
            ),
            h: motion::sample_spring(
                (
                    SharedString::from(format!("sb-h-{viewport_epoch}-{id}")),
                    "h",
                ),
                target.h,
                spring,
                window,
                cx,
            ),
        };
        visual_rects.insert(id.clone(), sampled);
        state.update(cx, |state, _| state.record_visual_rect(id.clone(), sampled));
        let body_view = springboard.mounted_views.get(item.active_tab_id()).cloned();
        let merge_target = merge_hud
            .as_ref()
            .is_some_and(|hud| hud.target_id == item.id());
        resting.push(springboard.render_card(
            item,
            sampled,
            editing,
            selected.as_deref() == Some(item.id()),
            merge_target,
            None,
            body_view,
            window,
            cx,
        ));
    }

    // Keep the dragged item's springs warm so release springs from the lifted rect.
    if let Some(rect) = lifted_rect {
        let id = lifted_id
            .clone()
            .or_else(|| preview_id.clone())
            .or_else(|| tear_tab.clone())
            .unwrap_or_default();
        for (axis, value) in [("x", rect.x), ("y", rect.y), ("w", rect.w), ("h", rect.h)] {
            let _ = motion::sample_spring(
                (
                    SharedString::from(format!("sb-{axis}-{viewport_epoch}-{id}")),
                    SharedString::from(axis),
                ),
                value,
                spring,
                window,
                cx,
            );
        }
    }

    let mut surface = div()
        .id("canvas-stage-surface")
        .test_support()
        .relative()
        .w(px(stage_w))
        .h(px(stage_h))
        .bg(theme.bg_canvas);

    if let Some(guides) = springboard.render_guides(&track_layout, editing, config.scaling_mode) {
        surface = surface.child(guides);
    }

    if merge_hud.is_none()
        && let Some(preview_id) = &preview_id
        && let Some(item) = live_items.iter().find(|item| item.id() == preview_id)
    {
        let target = visual_rect_for(&track_layout, rtl, stage_w, item.rect());
        surface = surface.child(
            div()
                .id("canvas-drop-slot")
                .test_support()
                .absolute()
                .left(px(target.x))
                .top(px(target.y))
                .w(px(target.w.max(1.0)))
                .h(px(target.h.max(1.0)))
                .rounded(metrics::RADIUS_MD)
                .border_2()
                .border_color(theme.accent.opacity(0.7)),
        );
    }

    if live_items.is_empty() {
        if let Some(empty) = springboard.empty_state.take() {
            surface = surface.child(empty);
        }
    } else {
        surface = surface.children(resting);
    }

    if let Some(rect) = lifted_rect {
        let merge_locked = merge_hud.as_ref().is_some_and(|hud| hud.locked);
        let opacity = if merge_locked {
            MERGING_OPACITY
        } else {
            DRAGGED_OPACITY
        };
        if let Some(item) = lifted_id
            .as_ref()
            .and_then(|id| live_items.iter().find(|item| item.id() == id))
        {
            let body_view = springboard.mounted_views.get(item.active_tab_id()).cloned();
            surface = surface.child(springboard.render_card(
                item,
                rect,
                editing,
                selected.as_deref() == Some(item.id()),
                false,
                Some(opacity),
                body_view,
                window,
                cx,
            ));
        } else if let Some(tab_id) = &tear_tab {
            let body_view = springboard.mounted_views.get(tab_id).cloned();
            let title = springboard.tabs_meta.get(tab_id).map_or_else(
                || SharedString::from(tab_id.clone()),
                |meta| meta.title.clone(),
            );
            surface = surface.child(render_tear_ghost(
                &springboard,
                tab_id,
                title,
                rect,
                opacity,
                body_view,
                editing,
                cx,
            ));
        }
    }

    if let Some(hud) = &merge_hud {
        surface = surface.child(render_merge_layer(&theme, hud, &visual_rects));
    }

    if active {
        let shield_state = springboard.state.clone();
        let finish_state = springboard.state.clone();
        let finish_event = springboard.on_event.clone();
        let finish: Rc<dyn Fn(&mut Window, &mut App)> = Rc::new(move |window, cx| {
            let event = finish_state.update(cx, |state, cx| state.finish_interaction(cx));
            if let Some(event) = event {
                finish_event(event, window, cx);
            }
        });
        let on_up = finish.clone();
        let on_up_out = finish;
        surface = surface.child(
            div()
                .id("canvas-interaction-shield")
                .test_support()
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_move(move |ev, _, cx| {
                    SpringboardState::route_pointer_move(&shield_state, ev.position, cx);
                })
                .on_mouse_up(MouseButton::Left, move |_, window, cx| on_up(window, cx))
                .on_mouse_up_out(MouseButton::Left, move |_, window, cx| {
                    on_up_out(window, cx)
                }),
        );
    }

    let key_state = springboard.state.clone();
    let key_event = springboard.on_event.clone();
    let bg_event = springboard.on_event.clone();
    let root_focus = springboard.stage_focus.clone();

    let stage_root = div()
        .id("canvas-stage")
        .test_support()
        .track_focus(&root_focus)
        .relative()
        .flex_1()
        .size_full()
        .min_h_0()
        .min_w_0()
        .bg(theme.bg_canvas)
        .on_key_down(move |ev: &KeyDownEvent, window, cx| {
            handle_key(&key_state, &key_event, ev, window, cx);
        })
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            bg_event(
                SpringboardEvent::BackgroundMouseDown {
                    modifiers: ev.modifiers,
                },
                window,
                cx,
            );
        });
    let needs_scroll =
        config.scaling_mode == CanvasResizeMode::FixedScroll || state.read(cx).overflows_viewport();
    match (needs_scroll, springboard.scroll_handle.take()) {
        (true, Some(handle)) => stage_root
            .overflow_scroll()
            .track_scroll(&handle)
            .child(surface)
            .into_any_element(),
        (true, None) => stage_root
            .overflow_scroll()
            .child(surface)
            .into_any_element(),
        (false, handle) => {
            if let Some(handle) = handle
                && handle.offset() != gpui_kit::Point::default()
            {
                handle.set_offset(gpui_kit::Point::default());
            }
            stage_root
                .overflow_hidden()
                .child(surface)
                .into_any_element()
        }
    }
}

fn handle_key(
    state: &Entity<SpringboardState>,
    on_event: &Rc<dyn Fn(SpringboardEvent, &mut Window, &mut App)>,
    ev: &KeyDownEvent,
    window: &mut Window,
    cx: &mut App,
) {
    if !state.read(cx).config().editing {
        return;
    }
    let key = ev.keystroke.key.as_str();
    if key == "escape" {
        if state.read(cx).active_interaction() {
            SpringboardState::cancel_interaction(state, cx);
        } else {
            on_event(SpringboardEvent::RequestExitEditMode, window, cx);
        }
        cx.stop_propagation();
        return;
    }
    let (dx, dy) = match key {
        "left" => (-1, 0),
        "right" => (1, 0),
        "up" => (0, -1),
        "down" => (0, 1),
        _ => return,
    };
    let items = state
        .read(cx)
        .nudge_or_resize_selected(dx, dy, ev.keystroke.modifiers.shift);
    if let Some(items) = items {
        on_event(SpringboardEvent::CommitItems(items), window, cx);
        cx.stop_propagation();
    }
}

fn render_tear_ghost(
    springboard: &Springboard,
    tab_id: &str,
    title: SharedString,
    rect: VisualRect,
    opacity: f32,
    body_view: Option<AnyView>,
    editing: bool,
    cx: &mut App,
) -> AnyElement {
    let theme = springboard.theme;
    let item = SpringboardItem::Tile {
        id: tab_id.to_owned(),
        tab_id: tab_id.to_owned(),
        rect: GridRect::new(0, 0, 1, 1),
    };
    let ctx = springboard.chrome_ctx(&item, editing, body_view);
    let contents = tile_chrome::render_tile_contents(&ctx, cx);
    SurfaceCard::stage(theme)
        .id(SharedString::from(format!("canvas-lifted-tab-{tab_id}")))
        .aria_label(title)
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w.max(1.0)))
        .h(px(rect.h.max(1.0)))
        .opacity(opacity)
        .overflow_hidden()
        .flex()
        .flex_col()
        .shadow(elevation::elevation_shadows(
            ElevationLevel::Popover,
            &theme,
        ))
        .child(contents)
        .into_any_element()
}

fn render_merge_layer(
    theme: &MonoTheme,
    hud: &MergeHud,
    visual_rects: &HashMap<String, VisualRect>,
) -> AnyElement {
    let Some(target_rect) = visual_rects.get(&hud.target_id).copied() else {
        return div().into_any_element();
    };
    div()
        .id("canvas-merge-layer")
        .absolute()
        .inset_0()
        .child(tile_chrome::render_merge_ring(
            &hud.target_id,
            target_rect,
            hud.locked,
            theme,
        ))
        .into_any_element()
}

impl RenderOnce for Springboard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        render_springboard(self, window, cx)
    }
}
