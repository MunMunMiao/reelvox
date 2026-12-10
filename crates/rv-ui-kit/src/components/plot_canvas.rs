//! Vector plotting foundation for real-time analyzers.
//!
//! [`PlotCanvas`] is the only place in the workspace that wraps `gpui_kit::canvas` for
//! custom drawing (guardrail Rule 5 lives here by exemption). Analyzer plugins paint
//! through [`PlotPainter`], which accepts design-token [`Hsla`] colours from
//! [`MeterPalette`](crate::theme::MeterPalette) and local `f32` geometry — never raw
//! colours or raw pixel literals (Rule 9).

use crate::theme::mono_font_family;
use gpui_kit::base::TestSupportExt;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Bounds, ContentMask, Corners, ElementId, Hsla, InteractiveElement as _,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _,
    PathBuilder, Pixels, Point, RenderImage, ScrollEvent, SharedString,
    StatefulInteractiveElement as _, Styled as _, TextRun, Window, canvas, div, fill,
    linear_color_stop, linear_gradient, point, px, size,
};
use std::cell::Cell;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

/// Circle approximation constant for four cubic Bézier quadrants.
const CIRCLE_KAPPA: f32 = 0.552_284_8;
/// A malformed dash pattern can never produce an unbounded number of path commands.
const MAX_DASH_SEGMENTS: usize = 4096;
/// Logical pixels per wheel line: converts line-based scroll deltas to pixels.
const SCROLL_LINE_HEIGHT: Pixels = px(24.);

/// A point in canvas-local logical pixels, measured from the canvas top-left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlotPoint {
    pub x: f32,
    pub y: f32,
}

/// A rectangle in canvas-local logical pixels, measured from the canvas top-left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlotRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl PlotRect {
    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }
}

/// Horizontal anchor of [`PlotPainter::draw_text`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlotTextAlign {
    Left,
    Center,
    Right,
}

/// A scroll-wheel event in canvas-local logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlotScrollEvent {
    pub point: PlotPoint,
    pub size: (f32, f32),
    /// Vertical wheel delta in logical pixels (positive scrolls down).
    pub delta_y: f32,
    pub shift: bool,
    pub secondary: bool,
}

/// A mouse pointer (down, move, or up) event in canvas-local logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlotPointerEvent {
    pub point: PlotPoint,
    pub size: (f32, f32),
    /// Number of clicks; `2` on a double click (`0` for a move).
    pub click_count: usize,
    pub shift: bool,
    pub secondary: bool,
}

/// Drawing surface handed to a [`PlotCanvas`] paint callback during the paint phase.
pub struct PlotPainter<'a> {
    bounds: Bounds<Pixels>,
    window: &'a mut Window,
    cx: &'a mut App,
}

impl fmt::Debug for PlotPainter<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PlotPainter")
            .field("bounds", &self.bounds)
            .finish_non_exhaustive()
    }
}

impl PlotPainter<'_> {
    /// Canvas width and height in logical pixels.
    pub fn size(&self) -> (f32, f32) {
        (
            self.bounds.size.width.as_f32(),
            self.bounds.size.height.as_f32(),
        )
    }

    pub fn fill_rect(&mut self, rect: PlotRect, color: Hsla) {
        let bounds = self.rect_bounds(rect);
        if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
            return;
        }
        self.window.paint_quad(fill(bounds, color));
    }

    /// Bottom-to-top two-stop gradient.
    pub fn fill_vertical_gradient(&mut self, rect: PlotRect, bottom: Hsla, top: Hsla) {
        let bounds = self.rect_bounds(rect);
        if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
            return;
        }
        self.window.paint_quad(fill(
            bounds,
            linear_gradient(
                0.,
                linear_color_stop(bottom, 0.),
                linear_color_stop(top, 1.),
            ),
        ));
    }

    /// Left-to-right two-stop gradient.
    pub fn fill_horizontal_gradient(&mut self, rect: PlotRect, left: Hsla, right: Hsla) {
        let bounds = self.rect_bounds(rect);
        if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
            return;
        }
        self.window.paint_quad(fill(
            bounds,
            linear_gradient(
                90.,
                linear_color_stop(left, 0.),
                linear_color_stop(right, 1.),
            ),
        ));
    }

    /// Paint a pre-built GPU image, clipped to `clip` and scaled into `image_rect`.
    ///
    /// Both rectangles are in canvas-local pixels. Painting is a texture blit, so zoom and
    /// pan are free of re-rasterization.
    pub fn draw_image(&mut self, clip: PlotRect, image_rect: PlotRect, image: Arc<RenderImage>) {
        let clip_bounds = self.rect_bounds(clip);
        let image_bounds = self.rect_bounds(image_rect);
        if clip_bounds.size.width <= px(0.)
            || clip_bounds.size.height <= px(0.)
            || image_bounds.size.width <= px(0.)
            || image_bounds.size.height <= px(0.)
        {
            return;
        }
        let _ = self.window.paint_image(
            clip_bounds,
            image_bounds,
            Corners::default(),
            image,
            0,
            false,
        );
    }

    pub fn stroke_line(&mut self, a: PlotPoint, b: PlotPoint, width: f32, color: Hsla) {
        if !valid_width(width) {
            return;
        }
        let mut path = PathBuilder::stroke(px(width));
        path.move_to(self.local(a));
        path.line_to(self.local(b));
        self.paint_stroke(path, color);
    }

    /// Stroke a crisp rectangle outline: plot borders and colorbar frames.
    pub fn stroke_rect(&mut self, rect: PlotRect, width: f32, color: Hsla) {
        if !valid_width(width)
            || !rect.w.is_finite()
            || !rect.h.is_finite()
            || rect.w <= 0.0
            || rect.h <= 0.0
        {
            return;
        }
        let mut path = PathBuilder::stroke(px(width));
        path.move_to(self.local(PlotPoint {
            x: rect.x,
            y: rect.y,
        }));
        path.line_to(self.local(PlotPoint {
            x: rect.right(),
            y: rect.y,
        }));
        path.line_to(self.local(PlotPoint {
            x: rect.right(),
            y: rect.bottom(),
        }));
        path.line_to(self.local(PlotPoint {
            x: rect.x,
            y: rect.bottom(),
        }));
        path.close();
        self.paint_stroke(path, color);
    }

    pub fn stroke_dashed_line(
        &mut self,
        a: PlotPoint,
        b: PlotPoint,
        width: f32,
        dash: f32,
        gap: f32,
        color: Hsla,
    ) {
        if !valid_width(width) {
            return;
        }
        let mut path = PathBuilder::stroke(px(width));
        let mut any = false;
        for_each_dash_segment(a, b, dash, gap, |start, end| {
            path.move_to(self.local(start));
            path.line_to(self.local(end));
            any = true;
        });
        if any {
            self.paint_stroke(path, color);
        }
    }

    pub fn stroke_polyline(&mut self, points: &[PlotPoint], width: f32, color: Hsla) {
        if !valid_width(width) || points.len() < 2 {
            return;
        }
        let mut path = PathBuilder::stroke(px(width));
        path.move_to(self.local(points[0]));
        for point in &points[1..] {
            path.line_to(self.local(*point));
        }
        self.paint_stroke(path, color);
    }

    pub fn fill_polygon(&mut self, points: &[PlotPoint], color: Hsla) {
        if points.len() < 3 {
            return;
        }
        let mut path = PathBuilder::fill();
        path.move_to(self.local(points[0]));
        for point in &points[1..] {
            path.line_to(self.local(*point));
        }
        path.close();
        if let Ok(path) = path.build() {
            self.window.paint_path(path, color);
        }
    }

    pub fn stroke_circle(&mut self, center: PlotPoint, radius: f32, width: f32, color: Hsla) {
        if !valid_width(width) || !radius.is_finite() || radius <= 0.0 {
            return;
        }
        let k = radius * CIRCLE_KAPPA;
        let origin = self.local(center);
        let r = px(radius);
        let k = px(k);
        let mut path = PathBuilder::stroke(px(width));
        path.move_to(point(origin.x + r, origin.y));
        path.cubic_bezier_to(
            point(origin.x, origin.y + r),
            point(origin.x + r, origin.y + k),
            point(origin.x + k, origin.y + r),
        );
        path.cubic_bezier_to(
            point(origin.x - r, origin.y),
            point(origin.x - k, origin.y + r),
            point(origin.x - r, origin.y + k),
        );
        path.cubic_bezier_to(
            point(origin.x, origin.y - r),
            point(origin.x - r, origin.y - k),
            point(origin.x - k, origin.y - r),
        );
        path.cubic_bezier_to(
            point(origin.x + r, origin.y),
            point(origin.x + k, origin.y - r),
            point(origin.x + r, origin.y - k),
        );
        path.close();
        self.paint_stroke(path, color);
    }

    /// Shape and paint one monospace line clipped to the canvas bounds.
    pub fn draw_text(
        &mut self,
        pos: PlotPoint,
        text: &str,
        font_size: Pixels,
        color: Hsla,
        align: PlotTextAlign,
    ) {
        if text.is_empty() || font_size <= px(0.) {
            return;
        }
        let text = text.replace('\n', " ");
        let mut font = self.window.text_style().font();
        font.family = mono_font_family(self.cx);
        let run = TextRun {
            len: text.len(),
            font,
            color,
            ..Default::default()
        };
        let line =
            self.window
                .text_system()
                .shape_line(SharedString::from(text), font_size, &[run], None);
        let width = line.width().as_f32();
        let x = match align {
            PlotTextAlign::Left => pos.x,
            PlotTextAlign::Center => pos.x - width * 0.5,
            PlotTextAlign::Right => pos.x - width,
        };
        let origin = self.local(PlotPoint { x, y: pos.y });
        let _ = line.paint(
            origin,
            font_size,
            gpui_kit::TextAlign::Left,
            None,
            self.window,
            self.cx,
        );
    }

    fn rect_bounds(&self, rect: PlotRect) -> Bounds<Pixels> {
        Bounds::new(
            self.local(PlotPoint {
                x: rect.x,
                y: rect.y,
            }),
            size(px(rect.w.max(0.)), px(rect.h.max(0.))),
        )
    }

    fn local(&self, p: PlotPoint) -> Point<Pixels> {
        point(
            self.bounds.origin.x + px(p.x),
            self.bounds.origin.y + px(p.y),
        )
    }

    fn paint_stroke(&mut self, path: PathBuilder, color: Hsla) {
        if let Ok(path) = path.build() {
            self.window.paint_path(path, color);
        }
    }
}

/// Clamp the painter's coordinate space to non-negative finite values.
fn valid_width(width: f32) -> bool {
    width.is_finite() && width > 0.0
}

/// Visit every dash segment of `a..b`; a degenerate pattern emits one solid segment.
fn for_each_dash_segment(
    a: PlotPoint,
    b: PlotPoint,
    dash: f32,
    gap: f32,
    mut visit: impl FnMut(PlotPoint, PlotPoint),
) {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let length = dx.hypot(dy);
    if !length.is_finite() || length <= 0.0 {
        return;
    }
    let step = dash + gap;
    if !dash.is_finite()
        || dash <= 0.0
        || gap.is_nan()
        || gap < 0.0
        || !step.is_finite()
        || step <= 0.0
    {
        visit(a, b);
        return;
    }
    let unit = (dx / length, dy / length);
    let mut start = 0.0_f32;
    let mut emitted = 0;
    while start < length && emitted < MAX_DASH_SEGMENTS {
        let end = (start + dash).min(length);
        let at = |distance: f32| PlotPoint {
            x: a.x + unit.0 * distance,
            y: a.y + unit.1 * distance,
        };
        visit(at(start), at(end));
        emitted += 1;
        start += step;
    }
}

type PlotPaintFn = Rc<dyn Fn(&mut PlotPainter<'_>)>;
type PlotClickHandler = Rc<dyn Fn(&mut Window, &mut App)>;
type PlotHoverHandler = Rc<dyn Fn(Option<PlotPoint>, &mut Window, &mut App)>;
type PlotHoverSizedHandler = Rc<dyn Fn(Option<(PlotPoint, (f32, f32))>, &mut Window, &mut App)>;
type PlotScrollHandler = Rc<dyn Fn(PlotScrollEvent, &mut Window, &mut App)>;
type PlotPointerHandler = Rc<dyn Fn(PlotPointerEvent, &mut Window, &mut App)>;

/// Builder for an interactive, clipped vector plot.
pub struct PlotCanvas {
    id: ElementId,
    paint: PlotPaintFn,
    bg: Option<Hsla>,
    a11y_label: Option<SharedString>,
    on_click: Option<PlotClickHandler>,
    on_hover: Option<PlotHoverHandler>,
    on_hover_sized: Option<PlotHoverSizedHandler>,
    on_scroll: Option<PlotScrollHandler>,
    on_mouse_down: Option<PlotPointerHandler>,
    on_mouse_up: Option<PlotPointerHandler>,
    on_mouse_move: Option<PlotPointerHandler>,
}

impl fmt::Debug for PlotCanvas {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PlotCanvas")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl PlotCanvas {
    pub fn new(id: impl Into<ElementId>, paint: impl Fn(&mut PlotPainter<'_>) + 'static) -> Self {
        Self {
            id: id.into(),
            paint: Rc::new(paint),
            bg: None,
            a11y_label: None,
            on_click: None,
            on_hover: None,
            on_hover_sized: None,
            on_scroll: None,
            on_mouse_down: None,
            on_mouse_up: None,
            on_mouse_move: None,
        }
    }

    pub fn bg(mut self, color: Hsla) -> Self {
        self.bg = Some(color);
        self
    }

    pub fn a11y_label(mut self, label: impl Into<SharedString>) -> Self {
        self.a11y_label = Some(label.into());
        self
    }

    pub fn on_click(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }

    /// `Some(local_point)` on each move inside the canvas, `None` when hover ends.
    pub fn on_hover(
        mut self,
        handler: impl Fn(Option<PlotPoint>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_hover = Some(Rc::new(handler));
        self
    }

    /// Like [`Self::on_hover`], but also reports the current canvas `(width, height)`.
    pub fn on_hover_sized(
        mut self,
        handler: impl Fn(Option<(PlotPoint, (f32, f32))>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_hover_sized = Some(Rc::new(handler));
        self
    }

    /// Wheel scrolling over the canvas, in local pixels and logical scroll units.
    pub fn on_scroll(
        mut self,
        handler: impl Fn(PlotScrollEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_scroll = Some(Rc::new(handler));
        self
    }

    /// Left-button press in local pixels; `click_count == 2` marks a double click.
    pub fn on_mouse_down(
        mut self,
        handler: impl Fn(PlotPointerEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_mouse_down = Some(Rc::new(handler));
        self
    }

    /// Left-button release in local pixels, including releases outside the canvas.
    pub fn on_mouse_up(
        mut self,
        handler: impl Fn(PlotPointerEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_mouse_up = Some(Rc::new(handler));
        self
    }

    /// Pointer motion in local pixels; enabled while the pointer is over the canvas.
    pub fn on_mouse_move(
        mut self,
        handler: impl Fn(PlotPointerEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_mouse_move = Some(Rc::new(handler));
        self
    }
}

/// Local coordinates plus canvas size for a window-space pointer position.
fn local_point_and_size(
    position: Point<Pixels>,
    bounds: Bounds<Pixels>,
) -> (PlotPoint, (f32, f32)) {
    (
        PlotPoint {
            x: (position.x - bounds.origin.x).as_f32(),
            y: (position.y - bounds.origin.y).as_f32(),
        },
        (bounds.size.width.as_f32(), bounds.size.height.as_f32()),
    )
}

/// Clamp a local point into `0..=size` for hover readouts.
fn clamp_point(point: PlotPoint, size: (f32, f32)) -> PlotPoint {
    PlotPoint {
        x: point.x.clamp(0., size.0),
        y: point.y.clamp(0., size.1),
    }
}

impl IntoElement for PlotCanvas {
    type Element = AnyElement;

    fn into_element(self) -> Self::Element {
        let Self {
            id,
            paint,
            bg,
            a11y_label,
            on_click,
            on_hover,
            on_hover_sized,
            on_scroll,
            on_mouse_down,
            on_mouse_up,
            on_mouse_move,
        } = self;
        let measured: Rc<Cell<Bounds<Pixels>>> = Rc::new(Cell::new(Bounds::default()));
        let prepaint_cell = Rc::clone(&measured);
        let mut element = div()
            .id(id)
            .test_support()
            .relative()
            .size_full()
            .when_some(a11y_label, |this, label| this.aria_label(label))
            .child(
                canvas(
                    move |bounds, _, _| prepaint_cell.set(bounds),
                    move |bounds, _, window, cx| {
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            if let Some(color) = bg {
                                window.paint_quad(fill(bounds, color));
                            }
                            let mut painter = PlotPainter { bounds, window, cx };
                            paint(&mut painter);
                        });
                    },
                )
                .absolute()
                .inset_0(),
            );
        if let Some(handler) = on_click {
            element = element.on_click(move |_, window, cx| handler(window, cx));
        }
        if let Some(handler) = on_scroll {
            let cell = Rc::clone(&measured);
            element = element.on_scroll(move |event: &ScrollEvent, window, cx| {
                let (point, size) = local_point_and_size(event.position, cell.get());
                handler(
                    PlotScrollEvent {
                        point: clamp_point(point, size),
                        size,
                        delta_y: event.delta.pixel_delta(SCROLL_LINE_HEIGHT).y.as_f32(),
                        shift: event.modifiers.shift,
                        secondary: event.modifiers.secondary(cx),
                    },
                    window,
                    cx,
                );
            });
        }
        if let Some(handler) = on_mouse_down {
            let cell = Rc::clone(&measured);
            element = element.on_mouse_down(
                MouseButton::Left,
                move |event: &MouseDownEvent, window, cx| {
                    let (point, size) = local_point_and_size(event.position, cell.get());
                    handler(
                        PlotPointerEvent {
                            point,
                            size,
                            click_count: event.click_count,
                            shift: event.modifiers.shift,
                            secondary: event.modifiers.secondary(cx),
                        },
                        window,
                        cx,
                    );
                },
            );
        }
        if let Some(handler) = on_mouse_up {
            let cell = Rc::clone(&measured);
            element = element
                .on_mouse_up(MouseButton::Left, {
                    let handler = Rc::clone(&handler);
                    let cell = Rc::clone(&cell);
                    move |event: &MouseUpEvent, window, cx| {
                        let (point, size) = local_point_and_size(event.position, cell.get());
                        handler(
                            PlotPointerEvent {
                                point,
                                size,
                                click_count: event.click_count,
                                shift: event.modifiers.shift,
                                secondary: event.modifiers.secondary(cx),
                            },
                            window,
                            cx,
                        );
                    }
                })
                // A release outside the canvas must still end a drag started inside it.
                .on_mouse_up_out(MouseButton::Left, {
                    let handler = Rc::clone(&handler);
                    move |event: &MouseUpEvent, window, cx| {
                        let (point, size) = local_point_and_size(event.position, cell.get());
                        handler(
                            PlotPointerEvent {
                                point,
                                size,
                                click_count: event.click_count,
                                shift: event.modifiers.shift,
                                secondary: event.modifiers.secondary(cx),
                            },
                            window,
                            cx,
                        );
                    }
                });
        }
        if on_hover.is_some() || on_hover_sized.is_some() || on_mouse_move.is_some() {
            let hover_move = on_hover.as_ref().map(Rc::clone);
            let hover_exit = on_hover.as_ref().map(Rc::clone);
            let sized_move = on_hover_sized.as_ref().map(Rc::clone);
            let sized_exit = on_hover_sized.as_ref().map(Rc::clone);
            let pointer_move = on_mouse_move.as_ref().map(Rc::clone);
            let wants_exit = hover_exit.is_some() || sized_exit.is_some();
            let cell = Rc::clone(&measured);
            element = element.on_mouse_move(move |event: &MouseMoveEvent, window, cx| {
                let (point, size) = local_point_and_size(event.position, cell.get());
                let inside =
                    point.x >= 0. && point.y >= 0. && point.x <= size.0 && point.y <= size.1;
                let clamped = clamp_point(point, size);
                if let Some(handler) = &hover_move {
                    handler(Some(clamped), window, cx);
                }
                if let Some(handler) = &sized_move {
                    handler(inside.then_some((clamped, size)), window, cx);
                }
                if let Some(handler) = &pointer_move {
                    handler(
                        PlotPointerEvent {
                            point,
                            size,
                            click_count: 0,
                            shift: event.modifiers.shift,
                            secondary: event.modifiers.secondary(cx),
                        },
                        window,
                        cx,
                    );
                }
            });
            if wants_exit {
                element = element.on_hover(move |hovered: &bool, window, cx| {
                    if !hovered {
                        if let Some(handler) = &hover_exit {
                            handler(None, window, cx);
                        }
                        if let Some(handler) = &sized_exit {
                            handler(None, window, cx);
                        }
                    }
                });
            }
        }
        element.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::MonoTheme;
    use gpui_kit::{
        AppContext as _, Context, ImageSource, Modifiers, Render, ScrollDelta, SharedUri,
    };
    use rv_core::{ColorThemeId, MeterPaletteChoice, ThemePreference, ThemeTokens};
    use std::cell::RefCell;

    #[derive(Default)]
    struct ProbeEvents {
        scroll: Vec<PlotScrollEvent>,
        down: Vec<PlotPointerEvent>,
        up: Vec<PlotPointerEvent>,
        moved: Vec<PlotPointerEvent>,
        hover: Vec<Option<PlotPoint>>,
        hover_sized: Vec<Option<(PlotPoint, (f32, f32))>>,
    }

    struct PlotProbe {
        events: Rc<RefCell<ProbeEvents>>,
        image: Arc<RenderImage>,
        stroke: Hsla,
    }

    impl Render for PlotProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let events = Rc::clone(&self.events);
            let image = Arc::clone(&self.image);
            let stroke = self.stroke;
            div().w(px(400.)).h(px(300.)).child(
                PlotCanvas::new("plot", move |painter| {
                    painter.draw_image(
                        PlotRect {
                            x: 0.,
                            y: 0.,
                            w: 200.,
                            h: 150.,
                        },
                        PlotRect {
                            x: 0.,
                            y: 0.,
                            w: 200.,
                            h: 150.,
                        },
                        Arc::clone(&image),
                    );
                    painter.stroke_rect(
                        PlotRect {
                            x: 4.,
                            y: 4.,
                            w: 100.,
                            h: 100.,
                        },
                        1.,
                        stroke,
                    );
                })
                .on_scroll({
                    let events = Rc::clone(&events);
                    move |event, _, _| events.borrow_mut().scroll.push(event)
                })
                .on_mouse_down({
                    let events = Rc::clone(&events);
                    move |event, _, _| events.borrow_mut().down.push(event)
                })
                .on_mouse_up({
                    let events = Rc::clone(&events);
                    move |event, _, _| events.borrow_mut().up.push(event)
                })
                .on_mouse_move({
                    let events = Rc::clone(&events);
                    move |event, _, _| events.borrow_mut().moved.push(event)
                })
                .on_hover({
                    let events = Rc::clone(&events);
                    move |point, _, _| events.borrow_mut().hover.push(point)
                })
                .on_hover_sized({
                    let events = Rc::clone(&events);
                    move |point, _, _| events.borrow_mut().hover_sized.push(point)
                }),
            )
        }
    }

    /// Build a real 2x2 GPU texture through gpui-base's synchronous test image source, so
    /// this crate needs no direct `image`/`smallvec` dependency.
    fn solid_image(window: &mut Window, cx: &mut App) -> Arc<RenderImage> {
        let source = gpui_kit::base::test_support::sized_image_source(2, 2)(&SharedUri::from(
            "test://spectrogram-frame",
        ));
        let ImageSource::Custom(loader) = source else {
            panic!("sized_image_source must return a custom loader");
        };
        loader(window, cx)
            .expect("the solid test image resolves synchronously")
            .expect("the solid test image is valid")
    }

    #[gpui_kit::test]
    fn plot_canvas_draw_image_and_pointer_scroll_events_dispatch_local_coordinates(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};

        cx.update(gpui_kit::init);
        let events = Rc::new(RefCell::new(ProbeEvents::default()));
        let stroke = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true).fg;
        let events_for_window = Rc::clone(&events);
        let (window, _) = crate::test_support::open_test_window(cx, None, move |window, cx| {
            let image = solid_image(window, cx);
            cx.new(|_| PlotProbe {
                events: Rc::clone(&events_for_window),
                image,
                stroke,
            })
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let bounds = window.find("plot").bounds();
            assert_eq!(bounds.size, size(px(400.), px(300.)));
            let origin = bounds.origin;

            // The scroll helper moves the pointer to the element centre first.
            window.scroll("plot", ScrollDelta::Lines(point(0., -2.)), cx);

            window.change_modifiers(
                Modifiers {
                    shift: true,
                    ..Default::default()
                },
                cx,
            );
            let at = point(origin.x + px(160.), origin.y + px(120.));
            window.pointer_move(at, None, cx);
            window.pointer_down(at, MouseButton::Left, cx);
            let dragged = point(at.x + px(12.), at.y + px(8.));
            window.pointer_move(dragged, Some(MouseButton::Left), cx);
            window.pointer_up(dragged, MouseButton::Left, cx);
        })
        .expect("test window updates");

        let events = events.borrow();
        let scroll = events.scroll.last().expect("scroll dispatched");
        assert_eq!(scroll.point, PlotPoint { x: 200., y: 150. });
        assert_eq!(scroll.size, (400., 300.));
        assert_eq!(scroll.delta_y, -48.);
        assert!(!scroll.shift);
        assert!(!scroll.secondary);

        let down = events.down.last().expect("mouse down dispatched");
        assert_eq!(down.point, PlotPoint { x: 160., y: 120. });
        assert_eq!(down.size, (400., 300.));
        assert_eq!(down.click_count, 1);
        assert!(down.shift);
        assert!(!down.secondary);

        let moved = events.moved.last().expect("pointer move dispatched");
        assert_eq!(moved.point, PlotPoint { x: 172., y: 128. });

        let up = events.up.last().expect("mouse up dispatched");
        assert_eq!(up.point, PlotPoint { x: 172., y: 128. });
        assert_eq!(up.click_count, 1);

        assert_eq!(
            events.hover.last().expect("hover dispatched"),
            &Some(PlotPoint { x: 172., y: 128. })
        );
        assert_eq!(
            events.hover_sized.last().expect("sized hover dispatched"),
            &Some((PlotPoint { x: 172., y: 128. }, (400., 300.)))
        );
    }

    fn segments(a: PlotPoint, b: PlotPoint, dash: f32, gap: f32) -> Vec<(PlotPoint, PlotPoint)> {
        let mut out = Vec::new();
        for_each_dash_segment(a, b, dash, gap, |start, end| out.push((start, end)));
        out
    }

    #[test]
    fn dashed_line_splits_into_uniform_segments() {
        let out = segments(
            PlotPoint { x: 0., y: 0. },
            PlotPoint { x: 100., y: 0. },
            10.,
            10.,
        );
        assert_eq!(out.len(), 5);
        assert_eq!(out[0].0, PlotPoint { x: 0., y: 0. });
        assert_eq!(out[0].1, PlotPoint { x: 10., y: 0. });
        assert_eq!(out[4].0, PlotPoint { x: 80., y: 0. });
        assert_eq!(out[4].1, PlotPoint { x: 90., y: 0. });
        // A dash that runs past the line end is clipped to it.
        let clipped = segments(
            PlotPoint { x: 0., y: 0. },
            PlotPoint { x: 25., y: 0. },
            10.,
            10.,
        );
        assert_eq!(
            clipped.last().copied(),
            Some((PlotPoint { x: 20., y: 0. }, PlotPoint { x: 25., y: 0. }))
        );
    }

    #[test]
    fn degenerate_dash_pattern_emits_one_segment_and_zero_length_emits_none() {
        assert_eq!(
            segments(
                PlotPoint { x: 0., y: 0. },
                PlotPoint { x: 30., y: 40. },
                0.,
                5.
            )
            .len(),
            1
        );
        assert!(
            segments(
                PlotPoint { x: 5., y: 5. },
                PlotPoint { x: 5., y: 5. },
                2.,
                2.
            )
            .is_empty()
        );
    }

    #[test]
    fn plot_rect_reports_far_edges() {
        let rect = PlotRect {
            x: 10.,
            y: 20.,
            w: 30.,
            h: 40.,
        };
        assert_eq!(rect.right(), 40.);
        assert_eq!(rect.bottom(), 60.);
    }

    #[test]
    fn meter_palette_projection_follows_choice_and_theme() {
        let light = MonoTheme::from_tokens(ThemeTokens::light(ColorThemeId::StudioStone), false);
        let dark = MonoTheme::from_tokens(ThemeTokens::dark(ColorThemeId::StudioStone), true);
        let light_mono = light.meter_palette(MeterPaletteChoice::Monochrome);
        assert_eq!(
            light_mono.bg,
            crate::theme::rgba_to_hsla(ThemeTokens::light(ColorThemeId::StudioStone).meter_mono.bg)
        );
        assert_ne!(
            light.meter_palette(MeterPaletteChoice::Monochrome).bg,
            dark.meter_palette(MeterPaletteChoice::Monochrome).bg
        );
        assert_eq!(
            light.meter_palette(MeterPaletteChoice::DarkScope),
            dark.meter_palette(MeterPaletteChoice::DarkScope)
        );
        assert_eq!(
            light
                .meter_palette(MeterPaletteChoice::Classic)
                .series
                .len(),
            6
        );
    }
}
