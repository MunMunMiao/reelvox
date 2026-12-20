//! Scroll container ([`ScrollArea`]) with axis/visibility control, `max_height`, and zero-hitbox
//! top/bottom scroll edge fade overlays.

use gpui_kit::base::{
    ElementExt as _, Scrollbar, ScrollbarAxis, ScrollbarMode, StyledExt as _, TestSupportExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, ElementId, IntoElement, ParentElement, Pixels, RenderOnce,
    ScrollHandle, StyleRefinement, Styled, Window, div, linear_color_stop, linear_gradient, px,
};

use rv_ui_kit::theme::{MonoTheme, ShellTheme};

const EDGE_FADE_H: Pixels = px(12.0);
const SCROLL_THRESHOLD_PX: f32 = 1.0;

/// Scrollable axis policy for [`ScrollArea`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollAreaAxes {
    #[default]
    Vertical,
    Horizontal,
    Both,
}

/// Scrollbar visibility policy for [`ScrollArea`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollAreaVisibility {
    /// Follows [`ShellTheme::scrollbar_visibility`] (macOS auto-fade vs hover-expand).
    #[default]
    Auto,
    Always,
    Hover,
    Never,
}

/// Scrollable container with an automatically bound native [`Scrollbar`], optional
/// `max_height`, axis/visibility control, and subtle scrolled-edge shadow fades.
#[derive(IntoElement)]
pub struct ScrollArea {
    id: ElementId,
    scrollbar_id: Option<ElementId>,
    handle: ScrollHandle,
    axes: ScrollAreaAxes,
    visibility: ScrollAreaVisibility,
    max_height: Option<Pixels>,
    edge_fades: bool,
    theme: Option<MonoTheme>,
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl_debug_non_exhaustive!(ScrollArea, id, axes, visibility);

impl ScrollArea {
    pub fn new(id: impl Into<ElementId>, handle: ScrollHandle) -> Self {
        Self {
            id: id.into(),
            scrollbar_id: None,
            handle,
            axes: ScrollAreaAxes::Vertical,
            visibility: ScrollAreaVisibility::Auto,
            max_height: None,
            edge_fades: true,
            theme: None,
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }

    builder_setters! {
        opt_into scrollbar_id: ElementId;
        axes: ScrollAreaAxes;
        visibility: ScrollAreaVisibility;
        opt max_height: Pixels;
        edge_fades: bool;
        opt theme: MonoTheme;
    }
}

impl_styled!(ScrollArea);
impl_parent_element!(ScrollArea);

impl RenderOnce for ScrollArea {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut scroller = div()
            .id(self.id.clone())
            .size_full()
            .track_scroll(&self.handle);
        scroller = match self.axes {
            ScrollAreaAxes::Vertical => scroller.overflow_y_scroll(),
            ScrollAreaAxes::Horizontal => scroller.overflow_x_scroll(),
            ScrollAreaAxes::Both => scroller.overflow_scroll(),
        };
        if let Some(max_h) = self.max_height {
            scroller = scroller.max_h(max_h);
        }
        let scroller = scroller
            .refine_style(&self.style)
            .children(self.children)
            .test_support();

        let sb_axis = match self.axes {
            ScrollAreaAxes::Vertical => ScrollbarAxis::Vertical,
            ScrollAreaAxes::Horizontal => ScrollbarAxis::Horizontal,
            ScrollAreaAxes::Both => ScrollbarAxis::Both,
        };
        let sb_mode = match self.visibility {
            ScrollAreaVisibility::Auto => cx
                .try_global::<ShellTheme>()
                .map_or(ScrollbarMode::Scrolling, |shell| {
                    shell.scrollbar_visibility.to_base_mode()
                }),
            ScrollAreaVisibility::Always => ScrollbarMode::Always,
            ScrollAreaVisibility::Hover => ScrollbarMode::Hover,
            ScrollAreaVisibility::Never => ScrollbarMode::Scrolling,
        };

        let bar_el = if self.visibility == ScrollAreaVisibility::Never {
            None
        } else {
            let bar = Scrollbar::new(&self.handle)
                .axis(sb_axis)
                .mode(sb_mode)
                .viewport_from_layout();
            Some(if let Some(bar_id) = self.scrollbar_id {
                div()
                    .id(bar_id)
                    .test_support()
                    .absolute()
                    .inset_0()
                    .child(bar)
                    .into_any_element()
            } else {
                bar.into_any_element()
            })
        };

        let overflow_seen =
            window.use_keyed_state((self.id.clone(), "scroll-overflow"), cx, |_, _| false);
        let handle_prepaint = self.handle.clone();
        let overflow_prepaint = overflow_seen.clone();

        let (show_top, show_bottom) = if self.edge_fades && self.axes != ScrollAreaAxes::Horizontal
        {
            let offset = self.handle.offset().y.as_f32();
            let max_offset = self.handle.max_offset().y.as_f32();
            let top = offset < -SCROLL_THRESHOLD_PX;
            let bottom =
                max_offset > SCROLL_THRESHOLD_PX && (offset + max_offset) > SCROLL_THRESHOLD_PX;
            (top, bottom)
        } else {
            (false, false)
        };

        let fade_color = self
            .theme
            .or_else(|| cx.try_global::<ShellTheme>().map(|s| s.theme))
            .map(|t| t.shadow_contact);

        div()
            .relative()
            .when(self.max_height.is_none(), |el| el.flex_1())
            .when_some(self.max_height, |el, max_h| el.max_h(max_h))
            .min_h_0()
            .min_w_0()
            .w_full()
            .on_prepaint(move |_: Bounds<Pixels>, window, cx| {
                let overflow = handle_prepaint.max_offset().y.as_f32() > SCROLL_THRESHOLD_PX;
                if *overflow_prepaint.read(cx) != overflow {
                    let prev_view = window.current_view();
                    overflow_prepaint.update(cx, |v, _| *v = overflow);
                    window.on_next_frame(move |_, cx| {
                        cx.notify(prev_view);
                    });
                }
            })
            .child(scroller)
            .when_some(fade_color.filter(|_| show_top), |el, color| {
                el.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(EDGE_FADE_H)
                        .bg(linear_gradient(
                            180.0,
                            linear_color_stop(color.opacity(0.45), 0.0),
                            linear_color_stop(color.opacity(0.0), 1.0),
                        )),
                )
            })
            .when_some(fade_color.filter(|_| show_bottom), |el, color| {
                el.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .h(EDGE_FADE_H)
                        .bg(linear_gradient(
                            180.0,
                            linear_color_stop(color.opacity(0.0), 0.0),
                            linear_color_stop(color.opacity(0.45), 1.0),
                        )),
                )
            })
            .when_some(bar_el, |el, bar| el.child(bar))
    }
}
