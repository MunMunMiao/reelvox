//! Global, trigger-connected, and point-anchored overlay positioning strategies.
//!
//! Wraps `gpui_kit::base::Positioner` with `beyond_window_area` boundary resolution,
//! deterministic viewport clamping, RTL `logical_anchor` mirroring, and pure-geometry
//! fallback solvers.

use std::rc::Rc;

use gpui_kit::base::{
    Align, LayoutDirection, Placement, Positioner, ResolvedPosition, logical_anchor,
};
use gpui_kit::{
    Anchor, AnyElement, App, Bounds, ElementId, InteractiveElement, IntoElement, ParentElement,
    Pixels, Point, Size, Styled, TestSupportExt, Window, bounds, div, point, px, size,
};

use super::stack::beyond_window_area;

const DEFAULT_POSITION_OFFSET: Pixels = px(4.);
const DEFAULT_POSITION_MARGIN: Pixels = px(8.);
const HALF_DIVISOR: f32 = 2.0;

/// Returns the host window's viewport bounds rooted at `(0, 0)`.
pub fn viewport_boundary(window: &Window) -> Bounds<Pixels> {
    bounds(Point::default(), window.viewport_size())
}

/// Resolves the active clamping boundary for a floating overlay.
///
/// Uses `explicit` when provided; otherwise uses `beyond_window_area(window)` when
/// `use_beyond_window` is `true`, falling back to the host viewport bounds.
pub fn resolve_overlay_boundary(
    explicit: Option<Bounds<Pixels>>,
    use_beyond_window: bool,
    window: &Window,
) -> Bounds<Pixels> {
    if let Some(boundary) = explicit {
        return boundary;
    }
    if use_beyond_window && let Some(area) = beyond_window_area(window) {
        return area;
    }
    viewport_boundary(window)
}

/// Clamps `target` so it stays inside `boundary` with `margin` inset on each edge.
///
/// When `target.size` exceeds the available span on an axis, it anchors cleanly to the
/// leading/top safe edge (`origin + margin`) rather than overflowing negative infinity.
pub fn clamp_bounds_to_boundary(
    mut target: Bounds<Pixels>,
    boundary: Bounds<Pixels>,
    margin: Pixels,
) -> Bounds<Pixels> {
    let min_x = boundary.origin.x + margin;
    let max_x = (boundary.origin.x + boundary.size.width - margin - target.size.width).max(min_x);
    target.origin.x = target.origin.x.clamp(min_x, max_x);

    let min_y = boundary.origin.y + margin;
    let max_y = (boundary.origin.y + boundary.size.height - margin - target.size.height).max(min_y);
    target.origin.y = target.origin.y.clamp(min_y, max_y);

    target
}

/// Deterministic floating geometry resolved by [`resolve_floating_geometry`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResolvedFloatingGeometry {
    /// Final clamped bounds of the floating overlay surface.
    pub bounds: Bounds<Pixels>,
    /// Resolved side relative to the trigger (may differ from preferred when flipped).
    pub placement: Placement,
    /// `true` when the placement flipped to the opposite side to fit within the boundary.
    pub flipped: bool,
    /// `true` when secondary clamping adjusted the origin to remain inside `boundary - margin`.
    pub clamped: bool,
}

fn candidate_origin_for_side(
    trigger: Bounds<Pixels>,
    overlay_size: Size<Pixels>,
    placement: Placement,
    align: Align,
    offset: Pixels,
    direction: LayoutDirection,
) -> Point<Pixels> {
    let resolved_align = match placement {
        Placement::Top | Placement::Bottom if direction.is_rtl() => match align {
            Align::Start => Align::End,
            Align::End => Align::Start,
            Align::Center => Align::Center,
        },
        _ => align,
    };

    let aligned_x = match resolved_align {
        Align::Start => trigger.left(),
        Align::Center => trigger.center().x - overlay_size.width / HALF_DIVISOR,
        Align::End => trigger.right() - overlay_size.width,
    };
    let aligned_y = match resolved_align {
        Align::Start => trigger.top(),
        Align::Center => trigger.center().y - overlay_size.height / HALF_DIVISOR,
        Align::End => trigger.bottom() - overlay_size.height,
    };

    match placement {
        Placement::Bottom => point(aligned_x, trigger.bottom() + offset),
        Placement::Top => point(aligned_x, trigger.top() - offset - overlay_size.height),
        Placement::Right => point(trigger.right() + offset, aligned_y),
        Placement::Left => point(trigger.left() - offset - overlay_size.width, aligned_y),
    }
}

fn flip_placement(placement: Placement) -> Placement {
    match placement {
        Placement::Top => Placement::Bottom,
        Placement::Bottom => Placement::Top,
        Placement::Left => Placement::Right,
        Placement::Right => Placement::Left,
    }
}

fn primary_axis_overflow(
    origin: Point<Pixels>,
    overlay_size: Size<Pixels>,
    boundary: Bounds<Pixels>,
    margin: Pixels,
    placement: Placement,
) -> Pixels {
    match placement {
        Placement::Bottom => {
            (origin.y + overlay_size.height - (boundary.bottom() - margin)).max(px(0.))
        }
        Placement::Top => ((boundary.top() + margin) - origin.y).max(px(0.)),
        Placement::Right => {
            (origin.x + overlay_size.width - (boundary.right() - margin)).max(px(0.))
        }
        Placement::Left => ((boundary.left() + margin) - origin.x).max(px(0.)),
    }
}

/// Pure deterministic placement + flip + viewport clamp solver for connected overlays.
pub fn resolve_floating_geometry(
    trigger_bounds: Bounds<Pixels>,
    preferred_size: Size<Pixels>,
    boundary: Bounds<Pixels>,
    placement: Placement,
    align: Align,
    offset: Pixels,
    margin: Pixels,
    direction: LayoutDirection,
) -> ResolvedFloatingGeometry {
    let primary_origin = candidate_origin_for_side(
        trigger_bounds,
        preferred_size,
        placement,
        align,
        offset,
        direction,
    );
    let primary_overflow =
        primary_axis_overflow(primary_origin, preferred_size, boundary, margin, placement);

    let (chosen_placement, chosen_origin, flipped) = if primary_overflow > px(0.) {
        let opposite = flip_placement(placement);
        let opposite_origin = candidate_origin_for_side(
            trigger_bounds,
            preferred_size,
            opposite,
            align,
            offset,
            direction,
        );
        let opposite_overflow =
            primary_axis_overflow(opposite_origin, preferred_size, boundary, margin, opposite);
        if opposite_overflow < primary_overflow {
            (opposite, opposite_origin, true)
        } else {
            (placement, primary_origin, false)
        }
    } else {
        (placement, primary_origin, false)
    };

    let raw_bounds = bounds(chosen_origin, preferred_size);
    let clamped_bounds = clamp_bounds_to_boundary(raw_bounds, boundary, margin);

    ResolvedFloatingGeometry {
        bounds: clamped_bounds,
        placement: chosen_placement,
        flipped,
        clamped: clamped_bounds != raw_bounds,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum GlobalAxisAlignment {
    Center,
    Start(Pixels),
    End(Pixels),
}

/// Global viewport positioning strategy for centered dialogs, notifications, and floating panels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlobalPositionStrategy {
    horizontal: GlobalAxisAlignment,
    vertical: GlobalAxisAlignment,
    top_inset: Pixels,
    margin: Pixels,
    width: Option<Pixels>,
    height: Option<Pixels>,
}

impl Default for GlobalPositionStrategy {
    fn default() -> Self {
        Self::new()
    }
}

impl GlobalPositionStrategy {
    /// Creates a centered global position strategy with default margin (`8 px`).
    #[must_use]
    pub fn new() -> Self {
        Self {
            horizontal: GlobalAxisAlignment::Center,
            vertical: GlobalAxisAlignment::Center,
            top_inset: px(0.),
            margin: DEFAULT_POSITION_MARGIN,
            width: None,
            height: None,
        }
    }

    /// Alias for [`GlobalPositionStrategy::new`].
    #[must_use]
    pub fn centered() -> Self {
        Self::new()
    }

    /// Centers horizontally within the safe boundary.
    #[must_use]
    pub fn center_horizontally(mut self) -> Self {
        self.horizontal = GlobalAxisAlignment::Center;
        self
    }

    /// Centers vertically within the safe boundary below `top_inset`.
    #[must_use]
    pub fn center_vertically(mut self) -> Self {
        self.vertical = GlobalAxisAlignment::Center;
        self
    }

    /// Offsets the overlay from the left edge of `boundary`.
    #[must_use]
    pub fn left(mut self, offset: Pixels) -> Self {
        self.horizontal = GlobalAxisAlignment::Start(offset);
        self
    }

    /// Offsets the overlay from the right edge of `boundary`.
    #[must_use]
    pub fn right(mut self, offset: Pixels) -> Self {
        self.horizontal = GlobalAxisAlignment::End(offset);
        self
    }

    /// Offsets the overlay from the top safe edge of `boundary`.
    #[must_use]
    pub fn top(mut self, offset: Pixels) -> Self {
        self.vertical = GlobalAxisAlignment::Start(offset);
        self
    }

    /// Offsets the overlay from the bottom edge of `boundary`.
    #[must_use]
    pub fn bottom(mut self, offset: Pixels) -> Self {
        self.vertical = GlobalAxisAlignment::End(offset);
        self
    }

    /// Reserves `top_inset` pixels at the top of the viewport (e.g., menu bar or CSD titlebar).
    #[must_use]
    pub fn top_inset(mut self, top_inset: Pixels) -> Self {
        self.top_inset = top_inset.max(px(0.));
        self
    }

    /// Sets the minimum viewport clamping margin (`0 px` or positive).
    #[must_use]
    pub fn margin(mut self, margin: Pixels) -> Self {
        self.margin = margin.max(px(0.));
        self
    }

    /// Constrains the overlay width when resolving bounds or mounting an element wrapper.
    #[must_use]
    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width);
        self
    }

    /// Constrains the overlay height when resolving bounds or mounting an element wrapper.
    #[must_use]
    pub fn height(mut self, height: Pixels) -> Self {
        self.height = Some(height);
        self
    }

    /// Resolves clamped bounds for `overlay_size` inside `boundary`.
    pub fn resolve(&self, overlay_size: Size<Pixels>, boundary: Bounds<Pixels>) -> Bounds<Pixels> {
        let effective_size = size(
            self.width.unwrap_or(overlay_size.width),
            self.height.unwrap_or(overlay_size.height),
        );
        let safe_boundary = bounds(
            point(boundary.origin.x, boundary.origin.y + self.top_inset),
            size(
                boundary.size.width,
                (boundary.size.height - self.top_inset).max(px(0.)),
            ),
        );

        let x = match self.horizontal {
            GlobalAxisAlignment::Center => {
                safe_boundary.origin.x
                    + (safe_boundary.size.width - effective_size.width) / HALF_DIVISOR
            }
            GlobalAxisAlignment::Start(offset) => safe_boundary.origin.x + offset,
            GlobalAxisAlignment::End(offset) => {
                safe_boundary.right() - offset - effective_size.width
            }
        };

        let y = match self.vertical {
            GlobalAxisAlignment::Center => {
                safe_boundary.origin.y
                    + (safe_boundary.size.height - effective_size.height) / HALF_DIVISOR
            }
            GlobalAxisAlignment::Start(offset) => safe_boundary.origin.y + offset,
            GlobalAxisAlignment::End(offset) => {
                safe_boundary.bottom() - offset - effective_size.height
            }
        };

        clamp_bounds_to_boundary(
            bounds(point(x, y), effective_size),
            safe_boundary,
            self.margin,
        )
    }

    /// Wraps `child` inside a full-viewport container positioned per this strategy.
    pub fn position_element(
        self,
        id: impl Into<ElementId>,
        child: impl IntoElement,
        window: &Window,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let top_inset = self.top_inset;
        let mut container = div()
            .id(id)
            .test_support()
            .absolute()
            .top(top_inset)
            .left_0()
            .w(viewport.width)
            .h((viewport.height - top_inset).max(px(0.)))
            .p(self.margin)
            .flex();

        container = match self.horizontal {
            GlobalAxisAlignment::Center => container.justify_center(),
            GlobalAxisAlignment::Start(_) => container.justify_start(),
            GlobalAxisAlignment::End(_) => container.justify_end(),
        };
        container = match self.vertical {
            GlobalAxisAlignment::Center => container.items_center(),
            GlobalAxisAlignment::Start(_) => container.items_start(),
            GlobalAxisAlignment::End(_) => container.items_end(),
        };

        let mut slot = div();
        if let Some(width) = self.width {
            slot = slot.w(width);
        }
        if let Some(height) = self.height {
            slot = slot.h(height);
        }
        slot = match self.horizontal {
            GlobalAxisAlignment::Start(offset) if offset > self.margin => {
                slot.ml(offset - self.margin)
            }
            GlobalAxisAlignment::End(offset) if offset > self.margin => {
                slot.mr(offset - self.margin)
            }
            _ => slot,
        };
        slot = match self.vertical {
            GlobalAxisAlignment::Start(offset) if offset > self.margin => {
                slot.mt(offset - self.margin)
            }
            GlobalAxisAlignment::End(offset) if offset > self.margin => {
                slot.mb(offset - self.margin)
            }
            _ => slot,
        };

        container.child(slot.child(child)).into_any_element()
    }
}

/// Trigger-connected positioning strategy wrapping `gpui_kit::base::Positioner::side`.
#[derive(Clone)]
pub struct ConnectedPositionStrategy {
    trigger_bounds: Bounds<Pixels>,
    placement: Placement,
    align: Align,
    offset: Pixels,
    margin: Pixels,
    boundary: Option<Bounds<Pixels>>,
    use_beyond_window: bool,
    occlude: bool,
    on_position: Option<Rc<dyn Fn(ResolvedPosition)>>,
}

impl std::fmt::Debug for ConnectedPositionStrategy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectedPositionStrategy")
            .field("trigger_bounds", &self.trigger_bounds)
            .field("placement", &self.placement)
            .field("align", &self.align)
            .field("offset", &self.offset)
            .field("margin", &self.margin)
            .field("boundary", &self.boundary)
            .field("use_beyond_window", &self.use_beyond_window)
            .field("occlude", &self.occlude)
            .field("has_on_position", &self.on_position.is_some())
            .finish()
    }
}

impl ConnectedPositionStrategy {
    /// Creates a connected positioner anchored to `trigger_bounds`.
    #[must_use]
    pub fn new(trigger_bounds: Bounds<Pixels>) -> Self {
        Self {
            trigger_bounds,
            placement: Placement::Bottom,
            align: Align::Start,
            offset: DEFAULT_POSITION_OFFSET,
            margin: DEFAULT_POSITION_MARGIN,
            boundary: None,
            use_beyond_window: true,
            occlude: true,
            on_position: None,
        }
    }

    /// Sets the preferred side relative to the trigger (`Bottom`, `Top`, `Left`, `Right`).
    #[must_use]
    pub fn placement(mut self, placement: Placement) -> Self {
        self.placement = placement;
        self
    }

    /// Sets the alignment along the cross axis (`Start`, `Center`, `End`, RTL-aware on horizontal edges).
    #[must_use]
    pub fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    /// Sets the gap between the trigger and the floating surface.
    #[must_use]
    pub fn offset(mut self, offset: Pixels) -> Self {
        self.offset = offset;
        self
    }

    /// Sets the minimum margin kept inside the clamping boundary.
    #[must_use]
    pub fn margin(mut self, margin: Pixels) -> Self {
        self.margin = margin.max(px(0.));
        self
    }

    /// Sets an explicit clamping boundary instead of viewport / `beyond_window_area`.
    #[must_use]
    pub fn boundary(mut self, boundary: Bounds<Pixels>) -> Self {
        self.boundary = Some(boundary);
        self
    }

    /// Controls whether `beyond_window_area(window)` expands the boundary beyond the host window.
    #[must_use]
    pub fn use_beyond_window(mut self, use_beyond_window: bool) -> Self {
        self.use_beyond_window = use_beyond_window;
        self
    }

    /// Controls whether the positioned surface calls `.occlude()` on its `Positioner`.
    #[must_use]
    pub fn occlude(mut self, occlude: bool) -> Self {
        self.occlude = occlude;
        self
    }

    /// Registers a callback invoked once prepaint resolves the final [`ResolvedPosition`].
    #[must_use]
    pub fn on_position(mut self, callback: impl Fn(ResolvedPosition) + 'static) -> Self {
        self.on_position = Some(Rc::new(callback));
        self
    }

    /// Computes deterministic floating bounds for a known `preferred_size`.
    pub fn resolve_geometry(
        &self,
        preferred_size: Size<Pixels>,
        boundary: Bounds<Pixels>,
        direction: LayoutDirection,
    ) -> ResolvedFloatingGeometry {
        resolve_floating_geometry(
            self.trigger_bounds,
            preferred_size,
            boundary,
            self.placement,
            self.align,
            self.offset,
            self.margin,
            direction,
        )
    }

    /// Builds a `gpui_kit::base::Positioner` wrapping `child`.
    pub fn build(self, child: impl IntoElement, window: &Window) -> AnyElement {
        let boundary = resolve_overlay_boundary(self.boundary, self.use_beyond_window, window);
        let mut positioner = Positioner::side(self.trigger_bounds)
            .placement(self.placement)
            .align(self.align)
            .offset(self.offset)
            .margin(self.margin)
            .boundary(boundary);

        if self.occlude {
            positioner = positioner.occlude();
        }
        if let Some(callback) = self.on_position {
            positioner = positioner.on_position(move |resolved| callback(resolved));
        }

        positioner.child(child).into_any_element()
    }
}

/// Point-anchored positioning strategy wrapping `gpui_kit::base::Positioner::corner`.
#[derive(Clone)]
pub struct PointPositionStrategy {
    position: Point<Pixels>,
    anchor: Anchor,
    respect_rtl: bool,
    margin: Pixels,
    boundary: Option<Bounds<Pixels>>,
    use_beyond_window: bool,
    occlude: bool,
    on_position: Option<Rc<dyn Fn(ResolvedPosition)>>,
}

impl std::fmt::Debug for PointPositionStrategy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PointPositionStrategy")
            .field("position", &self.position)
            .field("anchor", &self.anchor)
            .field("respect_rtl", &self.respect_rtl)
            .field("margin", &self.margin)
            .field("boundary", &self.boundary)
            .field("use_beyond_window", &self.use_beyond_window)
            .field("occlude", &self.occlude)
            .field("has_on_position", &self.on_position.is_some())
            .finish()
    }
}

impl PointPositionStrategy {
    /// Creates a point-anchored positioner targeting `position` (defaults to [`Anchor::TopLeft`]).
    #[must_use]
    pub fn at(position: Point<Pixels>) -> Self {
        Self {
            position,
            anchor: Anchor::TopLeft,
            respect_rtl: true,
            margin: DEFAULT_POSITION_MARGIN,
            boundary: None,
            use_beyond_window: true,
            occlude: true,
            on_position: None,
        }
    }

    /// Sets the corner/edge anchor placed at `position`.
    #[must_use]
    pub fn anchor(mut self, anchor: Anchor) -> Self {
        self.anchor = anchor;
        self
    }

    /// Controls whether horizontal anchors mirror automatically in RTL (`TopLeft <-> TopRight`).
    #[must_use]
    pub fn respect_rtl(mut self, respect_rtl: bool) -> Self {
        self.respect_rtl = respect_rtl;
        self
    }

    /// Sets the minimum margin kept inside the clamping boundary.
    #[must_use]
    pub fn margin(mut self, margin: Pixels) -> Self {
        self.margin = margin.max(px(0.));
        self
    }

    /// Sets an explicit clamping boundary instead of viewport / `beyond_window_area`.
    #[must_use]
    pub fn boundary(mut self, boundary: Bounds<Pixels>) -> Self {
        self.boundary = Some(boundary);
        self
    }

    /// Controls whether `beyond_window_area(window)` expands the clamping boundary.
    #[must_use]
    pub fn use_beyond_window(mut self, use_beyond_window: bool) -> Self {
        self.use_beyond_window = use_beyond_window;
        self
    }

    /// Controls whether `.occlude()` is set on the underlying `Positioner`.
    #[must_use]
    pub fn occlude(mut self, occlude: bool) -> Self {
        self.occlude = occlude;
        self
    }

    /// Registers a callback invoked once prepaint resolves the final [`ResolvedPosition`].
    #[must_use]
    pub fn on_position(mut self, callback: impl Fn(ResolvedPosition) + 'static) -> Self {
        self.on_position = Some(Rc::new(callback));
        self
    }

    /// Resolves the physical [`Anchor`] after optional RTL mirroring.
    pub fn resolve_anchor(&self, direction: LayoutDirection) -> Anchor {
        if self.respect_rtl {
            logical_anchor(self.anchor, direction)
        } else {
            self.anchor
        }
    }

    /// Computes clamped bounds for `overlay_size` around `position` inside `boundary`.
    pub fn resolve_geometry(
        &self,
        overlay_size: Size<Pixels>,
        boundary: Bounds<Pixels>,
        direction: LayoutDirection,
    ) -> Bounds<Pixels> {
        let anchor = self.resolve_anchor(direction);
        let origin = match anchor {
            Anchor::TopLeft => self.position,
            Anchor::TopRight => point(self.position.x - overlay_size.width, self.position.y),
            Anchor::BottomLeft => point(self.position.x, self.position.y - overlay_size.height),
            Anchor::BottomRight => point(
                self.position.x - overlay_size.width,
                self.position.y - overlay_size.height,
            ),
            Anchor::TopCenter => point(
                self.position.x - overlay_size.width / HALF_DIVISOR,
                self.position.y,
            ),
            Anchor::BottomCenter => point(
                self.position.x - overlay_size.width / HALF_DIVISOR,
                self.position.y - overlay_size.height,
            ),
            Anchor::LeftCenter => point(
                self.position.x,
                self.position.y - overlay_size.height / HALF_DIVISOR,
            ),
            Anchor::RightCenter => point(
                self.position.x - overlay_size.width,
                self.position.y - overlay_size.height / HALF_DIVISOR,
            ),
        };
        clamp_bounds_to_boundary(bounds(origin, overlay_size), boundary, self.margin)
    }

    /// Builds a `gpui_kit::base::Positioner` wrapping `child`.
    pub fn build(self, child: impl IntoElement, window: &Window, cx: &App) -> AnyElement {
        let direction = LayoutDirection::global(cx);
        let anchor = self.resolve_anchor(direction);
        let boundary = resolve_overlay_boundary(self.boundary, self.use_beyond_window, window);
        let mut positioner = Positioner::corner(anchor, self.position)
            .margin(self.margin)
            .boundary(boundary);

        if self.occlude {
            positioner = positioner.occlude();
        }
        if let Some(callback) = self.on_position {
            positioner = positioner.on_position(move |resolved| callback(resolved));
        }

        positioner.child(child).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext as _, Context, IntoElement, ParentElement, Render, Styled, TestSupportExt,
        Window, bounds, div, point, px, size,
    };

    use super::*;
    use crate::test_support::open_test_window;

    #[test]
    fn global_position_strategy_centers_and_respects_top_inset_and_margins() {
        let boundary = bounds(point(px(0.), px(0.)), size(px(800.), px(600.)));
        let centered = GlobalPositionStrategy::centered()
            .top_inset(px(40.))
            .resolve(size(px(200.), px(100.)), boundary);

        // Safe vertical span is [40..600] (560 px high); centered top is 40 + (560 - 100)/2 = 270.
        assert_eq!(centered.origin, point(px(300.), px(270.)));

        let oversized = GlobalPositionStrategy::centered()
            .margin(px(12.))
            .resolve(size(px(900.), px(700.)), boundary);
        assert_eq!(oversized.origin, point(px(12.), px(12.)));
    }

    #[test]
    fn connected_position_strategy_flips_on_overflow_and_mirrors_rtl_alignment() {
        let boundary = bounds(point(px(0.), px(0.)), size(px(400.), px(300.)));
        let near_bottom = bounds(point(px(100.), px(250.)), size(px(80.), px(30.)));
        let resolved = ConnectedPositionStrategy::new(near_bottom)
            .placement(Placement::Bottom)
            .align(Align::Start)
            .offset(px(4.))
            .margin(px(8.))
            .resolve_geometry(size(px(120.), px(100.)), boundary, LayoutDirection::Ltr);

        assert!(resolved.flipped);
        assert_eq!(resolved.placement, Placement::Top);
        assert_eq!(resolved.bounds.bottom(), px(246.));
        assert_eq!(resolved.bounds.left(), px(100.));

        // RTL Align::Start aligns the popup's right edge with the trigger's right edge.
        let trigger = bounds(point(px(200.), px(50.)), size(px(80.), px(30.)));
        let rtl = ConnectedPositionStrategy::new(trigger)
            .placement(Placement::Bottom)
            .align(Align::Start)
            .resolve_geometry(size(px(120.), px(40.)), boundary, LayoutDirection::Rtl);
        assert_eq!(rtl.bounds.right(), px(280.));
    }

    #[test]
    fn point_position_strategy_clamps_within_boundary_and_mirrors_rtl_anchor() {
        let boundary = bounds(point(px(0.), px(0.)), size(px(400.), px(300.)));
        let clamped = PointPositionStrategy::at(point(px(360.), px(270.)))
            .margin(px(8.))
            .resolve_geometry(size(px(100.), px(80.)), boundary, LayoutDirection::Ltr);
        assert_eq!(clamped.right(), px(392.));
        assert_eq!(clamped.bottom(), px(292.));

        let rtl = PointPositionStrategy::at(point(px(300.), px(100.)))
            .anchor(Anchor::TopLeft)
            .respect_rtl(true);
        assert_eq!(rtl.resolve_anchor(LayoutDirection::Rtl), Anchor::TopRight);
        let rtl_bounds =
            rtl.resolve_geometry(size(px(100.), px(50.)), boundary, LayoutDirection::Rtl);
        assert_eq!(rtl_bounds.right(), px(300.));
    }

    struct PositionerView {
        last_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    }

    impl Render for PositionerView {
        fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let last_bounds = Rc::clone(&self.last_bounds);
            let trigger = bounds(point(px(40.), px(40.)), size(px(100.), px(30.)));
            let popup = div()
                .id("connected-popup")
                .test_support()
                .w(px(120.))
                .h(px(60.));
            let positioned = ConnectedPositionStrategy::new(trigger)
                .placement(Placement::Bottom)
                .align(Align::Start)
                .offset(px(4.))
                .use_beyond_window(false)
                .on_position(move |resolved| {
                    *last_bounds.borrow_mut() = Some(resolved.bounds);
                })
                .build(popup, window);

            div().id("position-root").size_full().child(positioned)
        }
    }

    #[gpui_kit::test]
    async fn connected_position_strategy_builds_gpui_positioner(cx: &mut gpui_kit::TestAppContext) {
        let last_bounds = Rc::new(RefCell::new(None));
        let (handle, _view) = open_test_window(cx, Some(size(px(400.), px(300.))), {
            let last_bounds = Rc::clone(&last_bounds);
            move |_, cx| cx.new(|_| PositionerView { last_bounds })
        });

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();

        let resolved = last_bounds
            .borrow()
            .expect("Positioner::on_position must report resolved popup bounds");
        assert_eq!(resolved.origin, point(px(40.), px(74.)));
        assert_eq!(resolved.size, size(px(120.), px(60.)));
    }
}
