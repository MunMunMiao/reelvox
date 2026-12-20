//! Tile and group chrome for [`super::Springboard`].
//!
//! Both modes render the exact same body container; Edit Mode only *adds* absolutely
//! positioned overlays, so toggling Edit Mode is `0.0px` of layout shift.

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::base::{LogicalStyledExt as _, TestSupportExt as _, TestTextExt as _};
use gpui_kit::{
    AnyElement, AnyView, App, Entity, FocusHandle, InteractiveElement, IntoElement, MouseButton,
    MouseUpEvent, ParentElement, Pixels, SharedString, StatefulInteractiveElement, StyleRefinement,
    Styled, Window, div, px,
};
use rv_core::{GROUP_HEADER_HEIGHT_PX, ResizeDir};
use rv_ui_kit::icon::{Icon, IconName};

use crate::{
    BadgeVariant, ControlSize, MonoButton, MonoButtonVariant, StatusBadge, strip_tab,
    strip_tab_overlay_close, tab_strip, tab_strip_bar,
};
use rv_ui_kit::theme::{MonoTheme, metrics};

use super::model::{SpringboardCopy, SpringboardEvent, SpringboardItem, SpringboardTabMeta};
use super::state::SpringboardState;

const GROUP_HEADER_H: Pixels = px(GROUP_HEADER_HEIGHT_PX as f32);
const EDGE_HANDLE_THICKNESS: Pixels = px(6.);
const CORNER_HANDLE_SIZE: Pixels = px(10.);
const RESIZE_INSET: Pixels = px(8.);
const GROUP_EMPTY_DRAG_MIN_W: Pixels = px(24.);
const TITLE_PILL_MAX_W: Pixels = px(180.);
const COMPACT_TILE_MAX_ROWS: u16 = 5;
const EDIT_SHIELD_TINT: f32 = 0.42;
const EDIT_SHIELD_COMPACT_TINT: f32 = 1.0;
const EDIT_HEADER_OVERLAY_ALPHA: f32 = 1.0;
const RESIZE_DOT_SIZE: Pixels = px(8.);
const RESIZE_DOT_BORDER: Pixels = px(1.5);
const RESIZE_PILL_LONG: Pixels = px(20.);
const RESIZE_PILL_SHORT: Pixels = px(4.);

/// Everything needed to render one tile or group's contents.
pub(crate) struct TileChromeCtx<'a> {
    pub(crate) state: &'a Entity<SpringboardState>,
    pub(crate) item: &'a SpringboardItem,
    pub(crate) tabs: &'a HashMap<String, SpringboardTabMeta>,
    pub(crate) editing: bool,
    pub(crate) theme: &'a MonoTheme,
    pub(crate) copy: &'a SpringboardCopy,
    pub(crate) body_view: Option<AnyView>,
    pub(crate) tab_focuses: &'a HashMap<String, FocusHandle>,
    pub(crate) on_event: &'a Rc<dyn Fn(SpringboardEvent, &mut Window, &mut App)>,
}

/// Finishes a drag that started on this element, so a click without movement never leaks
/// an active interaction before the pointer shield mounts.
fn finish_handler(
    state: &Entity<SpringboardState>,
    on_event: &Rc<dyn Fn(SpringboardEvent, &mut Window, &mut App)>,
) -> impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static {
    let state = state.clone();
    let on_event = on_event.clone();
    move |_, window, cx| {
        let event = state.update(cx, |state, cx| state.finish_interaction(cx));
        if let Some(event) = event {
            on_event(event, window, cx);
        }
    }
}

fn tab_title(ctx: &TileChromeCtx<'_>, tab_id: &str) -> SharedString {
    ctx.tabs.get(tab_id).map_or_else(
        || SharedString::from(tab_id.to_owned()),
        |meta| meta.title.clone(),
    )
}

fn span_label(item: &SpringboardItem) -> SharedString {
    let rect = item.rect();
    SharedString::from(format!("{}×{}", rect.col_span, rect.row_span))
}

fn render_body(view: Option<AnyView>, theme: &MonoTheme) -> AnyElement {
    match view {
        Some(view) => div()
            .size_full()
            .overflow_hidden()
            .child(view.cached(StyleRefinement::default().size_full()))
            .into_any_element(),
        None => div().size_full().bg(theme.bg).into_any_element(),
    }
}

fn attach_item_drag<E: InteractiveElement>(el: E, ctx: &TileChromeCtx<'_>, item_id: &str) -> E {
    let state_drag = ctx.state.clone();
    let drag_item = item_id.to_owned();
    el.on_mouse_down(MouseButton::Left, move |ev, _, cx| {
        cx.stop_propagation();
        state_drag.update(cx, |state, cx| {
            state.start_item_drag(&drag_item, ev.position, cx);
        });
    })
    .on_mouse_up(MouseButton::Left, finish_handler(ctx.state, ctx.on_event))
}

fn edit_shield(
    ctx: &TileChromeCtx<'_>,
    shield_id: SharedString,
    item_id: &str,
    bg: gpui_kit::Hsla,
) -> gpui_kit::base::ObservedElement<gpui_kit::Stateful<gpui_kit::Div>> {
    attach_item_drag(
        div()
            .id(shield_id)
            .test_support()
            .absolute()
            .inset_0()
            .bg(bg)
            .occlude()
            .cursor_grab(),
        ctx,
        item_id,
    )
}

fn span_badge(ctx: &TileChromeCtx<'_>, id: &str) -> AnyElement {
    StatusBadge::new(
        SharedString::from(format!("canvas-span-{id}")),
        span_label(ctx.item),
        BadgeVariant::Neutral,
        *ctx.theme,
    )
    .into_any_element()
}

fn edit_icon_button(
    id: SharedString,
    icon: IconName,
    label: SharedString,
    theme: &MonoTheme,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui_kit::base::Button {
    MonoButton::icon_only(id, icon, label)
        .variant(MonoButtonVariant::Ghost)
        .size(ControlSize::Compact)
        .on_press(on_press)
        .build_base(theme)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// Renders the body plus (in Edit Mode) the unified grab overlay and arrange pills.
pub(crate) fn render_tile_contents(ctx: &TileChromeCtx<'_>, cx: &App) -> AnyElement {
    let body = render_body(ctx.body_view.clone(), ctx.theme);
    let body_layer = div()
        .id(SharedString::from(format!("canvas-body-{}", ctx.item.id())))
        .size_full()
        .overflow_hidden()
        .child(body);
    if !ctx.editing {
        return body_layer.into_any_element();
    }

    let SpringboardItem::Tile {
        id, tab_id, rect, ..
    } = ctx.item
    else {
        return body_layer.into_any_element();
    };
    let title = tab_title(ctx, tab_id);
    let drag_label = (ctx.copy.block_drag)(title.as_ref());
    let remove_label = (ctx.copy.block_remove)(title.as_ref());

    let remove_tab = tab_id.clone();
    let on_event = ctx.on_event.clone();

    let actions = div()
        .id(SharedString::from(format!("canvas-edit-actions-{id}")))
        .flex_row_dir(cx)
        .items_center()
        .gap_1()
        .flex_shrink_0()
        .child(span_badge(ctx, id))
        .child(edit_icon_button(
            SharedString::from(format!("canvas-remove-{id}")),
            IconName::X,
            remove_label,
            ctx.theme,
            move |window, cx| {
                on_event(
                    SpringboardEvent::RequestRemoveTab(remove_tab.clone()),
                    window,
                    cx,
                );
            },
        ));

    let compact = rect.row_span <= COMPACT_TILE_MAX_ROWS;
    let drag_pill = floating_title(ctx, id, title, drag_label, cx);
    let shield_bg = if compact {
        ctx.theme.bg_elev.opacity(EDIT_SHIELD_COMPACT_TINT)
    } else {
        ctx.theme.bg.opacity(EDIT_SHIELD_TINT)
    };
    let chrome_bar = if compact {
        div()
            .size_full()
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap_2()
            .px(metrics::SPACE_12)
            .child(drag_pill)
            .child(actions)
    } else {
        div()
            .w_full()
            .h(GROUP_HEADER_H)
            .flex_row_dir(cx)
            .items_center()
            .justify_between()
            .gap_2()
            .px(metrics::SPACE_8)
            .bg(ctx.theme.bg_elev.opacity(EDIT_HEADER_OVERLAY_ALPHA))
            .border_b_1()
            .border_color(ctx.theme.divider_subtle)
            .child(drag_pill)
            .child(actions)
    };

    let shield = edit_shield(
        ctx,
        SharedString::from(format!("canvas-body-shield-{id}")),
        id,
        shield_bg,
    )
    .child(chrome_bar);

    div()
        .size_full()
        .child(body_layer)
        .child(shield)
        .into_any_element()
}

fn floating_title(
    ctx: &TileChromeCtx<'_>,
    id: &str,
    title: SharedString,
    drag_label: SharedString,
    cx: &App,
) -> AnyElement {
    attach_item_drag(
        div()
            .id(SharedString::from(format!("canvas-drag-{id}")))
            .test_support()
            .flex_row_dir(cx)
            .items_center()
            .gap_1()
            .min_w_0()
            .px(metrics::SPACE_8)
            .py(metrics::SPACE_2)
            .rounded(metrics::RADIUS_FULL)
            .bg(ctx.theme.surface_button)
            .border_1()
            .border_color(ctx.theme.card_border)
            .cursor_grab()
            .aria_label(drag_label),
        ctx,
        id,
    )
    .child(
        Icon::new(IconName::GripVertical)
            .size(metrics::ICON_SIZE_SM)
            .text_color(ctx.theme.fg_3),
    )
    .child(
        div()
            .max_w(TITLE_PILL_MAX_W)
            .truncate()
            .text_size(metrics::FONT_SIZE_XS)
            .text_color(ctx.theme.fg)
            .child(title),
    )
    .into_any_element()
}

/// Renders a group's constant-height tab strip plus its body and Edit Mode shield.
pub(crate) fn render_group_contents(
    ctx: &TileChromeCtx<'_>,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let SpringboardItem::Group {
        id,
        tab_ids,
        active_tab_id,
        ..
    } = ctx.item
    else {
        return render_tile_contents(ctx, cx);
    };

    let chips: Vec<AnyElement> = tab_ids
        .iter()
        .map(|tab_id| render_chip(ctx, id, tab_id, active_tab_id, window, cx))
        .collect();

    let strip = tab_strip(
        SharedString::from(format!("canvas-group-{id}-tabs")),
        Some(ctx.copy.group_tab_list.clone()),
    )
    .flex_row_dir(cx)
    .items_center()
    .gap_1()
    .min_w_0()
    .children(chips);

    let mut header = tab_strip_bar(
        SharedString::from(format!("canvas-group-{id}-header")),
        ctx.theme,
        cx,
    )
    .h(GROUP_HEADER_H)
    .items_center()
    .px(metrics::SPACE_8)
    .child(
        div()
            .flex_row_dir(cx)
            .items_center()
            .gap_1()
            .min_w_0()
            .child(strip),
    );

    if ctx.editing {
        let title = tab_title(ctx, active_tab_id);
        let drag_label = (ctx.copy.block_drag)(title.as_ref());
        let ungroup_id = id.clone();
        let on_event = ctx.on_event.clone();
        header = header
            .child(attach_item_drag(
                div()
                    .id(SharedString::from(format!("canvas-drag-{id}")))
                    .test_support()
                    .flex_1()
                    .min_w(GROUP_EMPTY_DRAG_MIN_W)
                    .h_full()
                    .cursor_grab()
                    .aria_label(drag_label),
                ctx,
                id,
            ))
            .child(span_badge(ctx, id))
            .child(edit_icon_button(
                SharedString::from(format!("canvas-ungroup-{id}")),
                IconName::Ungroup,
                ctx.copy.group_ungroup.clone(),
                ctx.theme,
                move |window, cx| {
                    on_event(
                        SpringboardEvent::RequestUngroup(ungroup_id.clone()),
                        window,
                        cx,
                    );
                },
            ));
    } else {
        header = header.child(div().flex_1());
    }

    let body = render_body(ctx.body_view.clone(), ctx.theme);
    let mut body_layer = div()
        .id(SharedString::from(format!("canvas-group-body-{id}")))
        .flex_1()
        .min_h_0()
        .relative()
        .overflow_hidden()
        .child(div().size_full().overflow_hidden().child(body));
    if ctx.editing {
        body_layer = body_layer.child(edit_shield(
            ctx,
            SharedString::from(format!("canvas-group-shield-{id}")),
            id,
            ctx.theme.bg.opacity(EDIT_SHIELD_TINT),
        ));
    }

    div()
        .size_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(header)
        .child(body_layer)
        .into_any_element()
}

fn render_chip(
    ctx: &TileChromeCtx<'_>,
    group_id: &str,
    tab_id: &str,
    active_tab_id: &str,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let title = tab_title(ctx, tab_id);
    let is_active = tab_id == active_tab_id;
    let focus = ctx.tab_focuses.get(tab_id);
    let focused = focus.is_some_and(|handle| handle.is_focused(window));
    let default_span = ctx
        .tabs
        .get(tab_id)
        .map_or((8, 6), |meta| meta.default_span);

    let click_tab = tab_id.to_owned();
    let on_event_click = ctx.on_event.clone();
    let state_drag = ctx.state.clone();
    let group_for_drag = group_id.to_owned();
    let tab_for_drag = tab_id.to_owned();
    let editing = ctx.editing;
    let hover_group = SharedString::from(format!("canvas-tab-hover-{tab_id}"));

    let mut chip = strip_tab(
        SharedString::from(format!("canvas-tab-{tab_id}")),
        title.clone(),
        is_active,
        focus,
        ctx.theme,
        cx,
    )
    .group(hover_group.clone())
    .px(metrics::SPACE_8)
    .child(div().truncate().test_text(title.clone()).child(title))
    .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
        cx.stop_propagation();
        if editing {
            let new_item_id = state_drag.update(cx, |state, _| state.allocate_item_id());
            state_drag.update(cx, |state, cx| {
                state.start_tab_tear_drag(
                    &group_for_drag,
                    &tab_for_drag,
                    &new_item_id,
                    default_span,
                    ev.position,
                    cx,
                );
            });
        }
    })
    .on_mouse_up(MouseButton::Left, finish_handler(ctx.state, ctx.on_event))
    .on_click(move |_, window, cx| {
        on_event_click(SpringboardEvent::ActivateTab(click_tab.clone()), window, cx);
    });

    if ctx.editing {
        let on_event = ctx.on_event.clone();
        let close_tab = tab_id.to_owned();
        let close_btn = edit_icon_button(
            SharedString::from(format!("canvas-tab-{tab_id}-close")),
            IconName::X,
            ctx.copy.group_close_tab.clone(),
            ctx.theme,
            move |window, cx| {
                on_event(
                    SpringboardEvent::RequestRemoveTab(close_tab.clone()),
                    window,
                    cx,
                );
            },
        );
        chip = chip.child(strip_tab_overlay_close(
            hover_group,
            is_active,
            focused,
            ctx.theme,
            cx,
            close_btn,
        ));
    }

    chip.flex_shrink_0().into_any_element()
}

/// The eight resize handles. IDs stay `canvas-resize-{id}-{dir}`.
pub(crate) fn render_resize_handles(
    state: &Entity<SpringboardState>,
    item_id: &str,
    theme: &MonoTheme,
) -> Vec<AnyElement> {
    const HANDLES: &[(ResizeDir, &str)] = &[
        (ResizeDir::N, "n"),
        (ResizeDir::S, "s"),
        (ResizeDir::E, "e"),
        (ResizeDir::W, "w"),
        (ResizeDir::Nw, "nw"),
        (ResizeDir::Ne, "ne"),
        (ResizeDir::Sw, "sw"),
        (ResizeDir::Se, "se"),
    ];
    HANDLES
        .iter()
        .map(|&(dir, suffix)| {
            let state = state.clone();
            let id_owned = item_id.to_owned();
            let mut handle = div()
                .id(SharedString::from(format!(
                    "canvas-resize-{item_id}-{suffix}"
                )))
                .test_support()
                .absolute();
            let dot = |color: gpui_kit::Hsla| {
                div()
                    .size(RESIZE_DOT_SIZE)
                    .rounded_full()
                    .bg(theme.bg_elev)
                    .border(RESIZE_DOT_BORDER)
                    .border_color(color)
            };
            handle = match dir {
                ResizeDir::N | ResizeDir::S => {
                    let h = handle
                        .left(RESIZE_INSET)
                        .right(RESIZE_INSET)
                        .h(EDGE_HANDLE_THICKNESS)
                        .cursor_row_resize()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .w(RESIZE_PILL_LONG)
                                .h(RESIZE_PILL_SHORT)
                                .rounded_full()
                                .bg(theme.accent.opacity(0.65)),
                        );
                    if dir == ResizeDir::N {
                        h.top_0()
                    } else {
                        h.bottom_0()
                    }
                }
                ResizeDir::E | ResizeDir::W => {
                    let h = handle
                        .top(RESIZE_INSET)
                        .bottom(RESIZE_INSET)
                        .w(EDGE_HANDLE_THICKNESS)
                        .cursor_col_resize()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .w(RESIZE_PILL_SHORT)
                                .h(RESIZE_PILL_LONG)
                                .rounded_full()
                                .bg(theme.accent.opacity(0.65)),
                        );
                    if dir == ResizeDir::E {
                        h.right_0()
                    } else {
                        h.left_0()
                    }
                }
                ResizeDir::Nw | ResizeDir::Se | ResizeDir::Ne | ResizeDir::Sw => {
                    let h = handle
                        .w(CORNER_HANDLE_SIZE)
                        .h(CORNER_HANDLE_SIZE)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(dot(theme.accent));
                    match dir {
                        ResizeDir::Nw => h.top_0().left_0().cursor_nwse_resize(),
                        ResizeDir::Ne => h.top_0().right_0().cursor_nesw_resize(),
                        ResizeDir::Sw => h.bottom_0().left_0().cursor_nesw_resize(),
                        ResizeDir::Se => h.bottom_0().right_0().cursor_nwse_resize(),
                        _ => unreachable!(),
                    }
                }
            };
            handle
                .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                    cx.stop_propagation();
                    state.update(cx, |state, cx| {
                        state.start_resize(&id_owned, dir, ev.position, cx);
                    });
                })
                .into_any_element()
        })
        .collect()
}

/// A merge-hover ring painted over the target: subtle while dwelling, full accent once locked.
pub(crate) fn render_merge_ring(
    target_id: &str,
    rect: super::intent::VisualRect,
    locked: bool,
    theme: &MonoTheme,
) -> AnyElement {
    let (border, fill) = if locked {
        (theme.accent, theme.accent_soft.opacity(0.28))
    } else {
        (theme.accent.opacity(0.45), theme.accent_soft.opacity(0.10))
    };
    div()
        .id(SharedString::from(format!("canvas-merge-ring-{target_id}")))
        .test_support()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.w.max(1.0)))
        .h(px(rect.h.max(1.0)))
        .border_2()
        .border_color(border)
        .bg(fill)
        .rounded(metrics::RADIUS_SM)
        .into_any_element()
}
