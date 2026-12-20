//! Headless viewport measurement, scroll event dispatch, and virtual scroll range strategies.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::{Rc, Weak};

use gpui_kit::base::{ElementExt as _, StyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Axis, Bounds, ElementId, Global, IntoElement, ParentElement, Pixels,
    RenderOnce, ScrollHandle, Size, StyleRefinement, Window, div, px,
};

const DEFAULT_MIN_BUFFER_PX: Pixels = px(100.);
const DEFAULT_MAX_BUFFER_PX: Pixels = px(200.);
const SCROLL_EPSILON_PX: f32 = 0.001;

/// Rectangular snapshot of a viewport in logical window coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewportRect {
    pub top: Pixels,
    pub left: Pixels,
    pub width: Pixels,
    pub height: Pixels,
    pub bottom: Pixels,
    pub right: Pixels,
}

impl ViewportRect {
    /// Builds a [`ViewportRect`] from GPUI [`Bounds<Pixels>`].
    pub fn from_bounds(bounds: Bounds<Pixels>) -> Self {
        Self {
            top: bounds.origin.y,
            left: bounds.origin.x,
            width: bounds.size.width,
            height: bounds.size.height,
            bottom: bounds.origin.y + bounds.size.height,
            right: bounds.origin.x + bounds.size.width,
        }
    }

    /// Builds a zero-origin [`ViewportRect`] from viewport [`Size<Pixels>`].
    pub fn from_size(size: Size<Pixels>) -> Self {
        Self::from_bounds(Bounds::new(Default::default(), size))
    }

    /// Converts this rectangle back into GPUI [`Bounds<Pixels>`].
    pub fn to_bounds(self) -> Bounds<Pixels> {
        Bounds::new(
            gpui_kit::point(self.left, self.top),
            gpui_kit::size(self.width, self.height),
        )
    }
}

type ViewportListener = Rc<dyn Fn(ViewportRect)>;

/// RAII subscription handle for [`ViewportRuler::on_change`].
#[derive(Clone)]
pub struct ViewportChangeSubscription {
    _token: Rc<()>,
}

impl std::fmt::Debug for ViewportChangeSubscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ViewportChangeSubscription")
            .finish_non_exhaustive()
    }
}

struct ViewportListenerEntry {
    alive: Weak<()>,
    callback: ViewportListener,
}

/// Measures the active viewport and notifies subscribers when dimensions change.
#[derive(Default)]
pub struct ViewportRuler {
    last_size: Option<Size<Pixels>>,
    listeners: RefCell<Vec<ViewportListenerEntry>>,
}

impl Global for ViewportRuler {}

impl std::fmt::Debug for ViewportRuler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ViewportRuler")
            .field("last_size", &self.last_size)
            .field("listeners", &self.listener_count())
            .finish()
    }
}

impl ViewportRuler {
    /// Creates an empty [`ViewportRuler`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Ensures a global [`ViewportRuler`] exists on `cx`.
    pub fn ensure(cx: &mut App) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
        }
    }

    /// Reads the live viewport size from `window`.
    pub fn viewport_size(window: &Window) -> Size<Pixels> {
        window.viewport_size()
    }

    /// Reads the live viewport rectangle from `window`.
    pub fn viewport_rect(window: &Window) -> ViewportRect {
        ViewportRect::from_size(window.viewport_size())
    }

    /// Reads the live viewport bounds from `window`.
    pub fn bounds(window: &Window) -> Bounds<Pixels> {
        Self::viewport_rect(window).to_bounds()
    }

    /// Reads the window's active `1rem` scaling axis (`window.rem_size()`).
    pub fn rem_size(window: &Window) -> Pixels {
        window.rem_size()
    }

    /// Records the latest viewport size and notifies live listeners if it changed.
    pub fn record_size(&mut self, size: Size<Pixels>) -> bool {
        if self.last_size == Some(size) {
            return false;
        }
        self.last_size = Some(size);
        let rect = ViewportRect::from_size(size);
        let callbacks = {
            let mut list = self.listeners.borrow_mut();
            list.retain(|entry| entry.alive.strong_count() > 0);
            list.iter()
                .map(|entry| Rc::clone(&entry.callback))
                .collect::<Vec<_>>()
        };
        for cb in callbacks {
            cb(rect);
        }
        true
    }

    /// Records the current size of `window` into the ruler.
    pub fn sync_window(&mut self, window: &Window) -> bool {
        self.record_size(window.viewport_size())
    }

    /// Last recorded viewport size, if any.
    pub const fn current_size(&self) -> Option<Size<Pixels>> {
        self.last_size
    }

    /// Last recorded viewport rectangle, if any.
    pub fn current_rect(&self) -> Option<ViewportRect> {
        self.last_size.map(ViewportRect::from_size)
    }

    /// Subscribes to viewport size changes; dropping the returned token unsubscribes.
    pub fn on_change(
        &mut self,
        listener: impl Fn(ViewportRect) + 'static,
    ) -> ViewportChangeSubscription {
        let token = Rc::new(());
        let mut list = self.listeners.borrow_mut();
        list.retain(|entry| entry.alive.strong_count() > 0);
        list.push(ViewportListenerEntry {
            alive: Rc::downgrade(&token),
            callback: Rc::new(listener),
        });
        ViewportChangeSubscription { _token: token }
    }

    /// Number of active change listeners.
    pub fn listener_count(&self) -> usize {
        let mut list = self.listeners.borrow_mut();
        list.retain(|entry| entry.alive.strong_count() > 0);
        list.len()
    }
}

/// RAII registration handle keeping a scrollable container registered on [`ScrollDispatcher`].
#[derive(Clone)]
pub struct ScrollableToken {
    _token: Rc<()>,
}

impl std::fmt::Debug for ScrollableToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ScrollableToken").finish_non_exhaustive()
    }
}

/// RAII subscription handle for [`ScrollDispatcher::on_scrolled`].
#[derive(Clone)]
pub struct ScrollSubscription {
    _token: Rc<()>,
}

impl std::fmt::Debug for ScrollSubscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ScrollSubscription").finish_non_exhaustive()
    }
}

#[derive(Clone)]
struct ScrollableEntry {
    id: ElementId,
    handle: ScrollHandle,
    bounds: Option<Bounds<Pixels>>,
    alive: Weak<()>,
}

type ScrollListener = Rc<dyn Fn(&ElementId, &ScrollHandle)>;

struct ScrollListenerEntry {
    alive: Weak<()>,
    callback: ScrollListener,
}

/// Coordinates registered scroll containers and broadcasts scroll notifications.
#[derive(Default)]
pub struct ScrollDispatcher {
    containers: RefCell<Vec<ScrollableEntry>>,
    listeners: RefCell<Vec<ScrollListenerEntry>>,
}

impl Global for ScrollDispatcher {}

impl std::fmt::Debug for ScrollDispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScrollDispatcher")
            .field("containers", &self.len())
            .finish_non_exhaustive()
    }
}

impl ScrollDispatcher {
    /// Creates an empty [`ScrollDispatcher`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Ensures a global [`ScrollDispatcher`] is installed on `cx`.
    pub fn ensure(cx: &mut App) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
        }
    }

    fn prune_containers(&self) {
        self.containers
            .borrow_mut()
            .retain(|entry| entry.alive.strong_count() > 0);
    }

    /// Registers a scrollable container (`id` + `handle`) until the returned [`ScrollableToken`] drops.
    pub fn register(&mut self, id: impl Into<ElementId>, handle: ScrollHandle) -> ScrollableToken {
        let id = id.into();
        let token = Rc::new(());
        let mut containers = self.containers.borrow_mut();
        containers.retain(|entry| entry.alive.strong_count() > 0 && entry.id != id);
        containers.push(ScrollableEntry {
            id,
            handle,
            bounds: None,
            alive: Rc::downgrade(&token),
        });
        ScrollableToken { _token: token }
    }

    /// Updates the measured window bounds of a registered scrollable container.
    pub fn update_bounds(&self, id: &ElementId, bounds: Bounds<Pixels>) {
        self.prune_containers();
        if let Some(entry) = self
            .containers
            .borrow_mut()
            .iter_mut()
            .find(|entry| &entry.id == id)
        {
            entry.bounds = Some(bounds);
        }
    }

    /// Explicitly removes `id` from the dispatcher.
    pub fn unregister(&mut self, id: &ElementId) {
        self.containers
            .borrow_mut()
            .retain(|entry| entry.alive.strong_count() > 0 && &entry.id != id);
    }

    /// Returns `true` if `id` is currently registered.
    pub fn contains(&self, id: &ElementId) -> bool {
        self.prune_containers();
        self.containers.borrow().iter().any(|entry| &entry.id == id)
    }

    /// Returns the number of live registered scroll containers.
    pub fn len(&self) -> usize {
        self.prune_containers();
        self.containers.borrow().len()
    }

    /// Returns `true` when no scrollable container is registered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Looks up the [`ScrollHandle`] registered under `id`.
    pub fn get_handle(&self, id: &ElementId) -> Option<ScrollHandle> {
        self.prune_containers();
        self.containers
            .borrow()
            .iter()
            .find(|entry| &entry.id == id)
            .map(|entry| entry.handle.clone())
    }

    /// Subscribes to scroll notifications across registered containers.
    pub fn on_scrolled(
        &mut self,
        listener: impl Fn(&ElementId, &ScrollHandle) + 'static,
    ) -> ScrollSubscription {
        let token = Rc::new(());
        let mut list = self.listeners.borrow_mut();
        list.retain(|entry| entry.alive.strong_count() > 0);
        list.push(ScrollListenerEntry {
            alive: Rc::downgrade(&token),
            callback: Rc::new(listener),
        });
        ScrollSubscription { _token: token }
    }

    /// Notifies subscribers that `id` (or all registered scrollables if `None`) scrolled.
    pub fn scrolled(&self, id: Option<&ElementId>) {
        self.prune_containers();
        let targets: Vec<(ElementId, ScrollHandle)> = {
            let containers = self.containers.borrow();
            match id {
                Some(target_id) => containers
                    .iter()
                    .filter(|entry| &entry.id == target_id)
                    .map(|entry| (entry.id.clone(), entry.handle.clone()))
                    .collect(),
                None => containers
                    .iter()
                    .map(|entry| (entry.id.clone(), entry.handle.clone()))
                    .collect(),
            }
        };
        if targets.is_empty() {
            return;
        }
        let callbacks = {
            let mut list = self.listeners.borrow_mut();
            list.retain(|entry| entry.alive.strong_count() > 0);
            list.iter()
                .map(|entry| Rc::clone(&entry.callback))
                .collect::<Vec<_>>()
        };
        for (target_id, handle) in &targets {
            for cb in &callbacks {
                cb(target_id, handle);
            }
        }
    }

    /// Returns every registered scroll container whose recorded bounds intersect or contain `bounds`.
    pub fn ancestor_containers(&self, bounds: Bounds<Pixels>) -> Vec<(ElementId, ScrollHandle)> {
        self.prune_containers();
        self.containers
            .borrow()
            .iter()
            .filter(|entry| {
                let b = entry.bounds.unwrap_or_else(|| entry.handle.bounds());
                b.size.width > px(0.) && b.size.height > px(0.) && b.intersects(&bounds)
            })
            .map(|entry| (entry.id.clone(), entry.handle.clone()))
            .collect()
    }

    /// Returns all currently registered scroll containers.
    pub fn containers(&self) -> Vec<(ElementId, ScrollHandle)> {
        self.prune_containers();
        self.containers
            .borrow()
            .iter()
            .map(|entry| (entry.id.clone(), entry.handle.clone()))
            .collect()
    }

    /// Registers a scrollable container on the global [`ScrollDispatcher`].
    pub fn register_global(
        id: impl Into<ElementId>,
        handle: ScrollHandle,
        cx: &mut App,
    ) -> ScrollableToken {
        Self::ensure(cx);
        cx.global_mut::<Self>().register(id, handle)
    }

    /// Broadcasts a scroll notification on the global [`ScrollDispatcher`].
    pub fn scrolled_global(id: Option<&ElementId>, cx: &App) {
        if let Some(dispatcher) = cx.try_global::<Self>() {
            dispatcher.scrolled(id);
        }
    }
}

/// Headless GPUI container registering its [`ScrollHandle`] with [`ScrollDispatcher`] and
/// reporting prepaint bounds + wheel scroll events without imposing visual styles.
#[derive(IntoElement)]
pub struct CdkScrollable {
    id: ElementId,
    handle: ScrollHandle,
    axis: Axis,
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl std::fmt::Debug for CdkScrollable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdkScrollable")
            .field("id", &self.id)
            .field("axis", &self.axis)
            .finish_non_exhaustive()
    }
}

impl CdkScrollable {
    /// Creates an unstyled scrollable wrapper bound to `handle`.
    pub fn new(id: impl Into<ElementId>, handle: ScrollHandle) -> Self {
        Self {
            id: id.into(),
            handle,
            axis: Axis::Vertical,
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }

    /// Sets the primary scrollable axis (`Vertical` by default).
    pub fn axis(mut self, axis: Axis) -> Self {
        self.axis = axis;
        self
    }
}

impl_styled!(CdkScrollable);
impl_parent_element!(CdkScrollable);

impl RenderOnce for CdkScrollable {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id;
        let handle = self.handle;
        let id_for_token = id.clone();
        let handle_for_token = handle.clone();
        let _token = window.use_keyed_state((id.clone(), "cdk-scrollable"), cx, |_, cx| {
            ScrollDispatcher::register_global(id_for_token, handle_for_token, cx)
        });

        let id_prepaint = id.clone();
        let id_wheel = id.clone();
        let mut el = div()
            .id(id)
            .test_support()
            .track_scroll(&handle)
            .on_prepaint(move |bounds, _, cx| {
                if let Some(dispatcher) = cx.try_global::<ScrollDispatcher>() {
                    dispatcher.update_bounds(&id_prepaint, bounds);
                }
            })
            .on_scroll(move |_, _, cx| {
                ScrollDispatcher::scrolled_global(Some(&id_wheel), cx);
            });

        el = match self.axis {
            Axis::Vertical => el.overflow_y_scroll(),
            Axis::Horizontal => el.overflow_x_scroll(),
        };

        el.refine_style(&self.style).children(self.children)
    }
}

/// Strategy calculating which slice of virtualized items should be rendered for a viewport.
pub trait VirtualScrollStrategy {
    /// Attaches the strategy to a viewport with `total_items` and `viewport_extent`.
    fn attach(&mut self, total_items: usize, viewport_extent: Pixels);
    /// Detaches the strategy and clears cached range state.
    fn detach(&mut self);
    /// Whether [`Self::attach`] is currently active.
    fn is_attached(&self) -> bool;
    /// Updates rendered range after the viewport scrolled to positive `scroll_offset`.
    fn on_content_scrolled(
        &mut self,
        scroll_offset: Pixels,
        viewport_extent: Pixels,
        total_items: usize,
    ) -> Range<usize>;
    /// Updates rendered range when `total_items` changes.
    fn on_data_length_changed(
        &mut self,
        total_items: usize,
        viewport_extent: Pixels,
        scroll_offset: Pixels,
    ) -> Range<usize>;
    /// Updates rendered range after content renders or viewport resizes.
    fn on_content_rendered(
        &mut self,
        total_items: usize,
        viewport_extent: Pixels,
        scroll_offset: Pixels,
    ) -> Range<usize>;
    /// Returns the total scrollable extent for `total_items`.
    fn measure_total_content_size(&self, total_items: usize) -> Pixels;
    /// Returns the content-space offset for item `index`.
    fn offset_for_index(&self, index: usize) -> Pixels;
    /// Returns the item index covering content-space `offset`.
    fn index_for_offset(&self, offset: Pixels) -> usize;
    /// Current rendered item range (`start..end`).
    fn rendered_range(&self) -> Range<usize>;
    /// Content-space pixel offset of [`Self::rendered_range`]'s first rendered item.
    fn content_offset(&self) -> Pixels;
    /// Computes the clamped positive scroll offset needed to bring `index` into view.
    fn scroll_to_index_offset(
        &self,
        index: usize,
        viewport_extent: Pixels,
        total_items: usize,
        current_offset: Pixels,
    ) -> Pixels;
}

/// Snapshot produced by [`FixedSizeVirtualScrollStrategy::snapshot`] for virtual list wrappers.
#[derive(Clone, Debug, PartialEq)]
pub struct VirtualScrollSnapshot {
    pub rendered_range: Range<usize>,
    pub content_offset: Pixels,
    pub total_content_size: Pixels,
    pub trailing_spacer_size: Pixels,
}

/// Virtual scrolling strategy for uniform fixed-height (or fixed-width) items with hysteresis buffers.
#[derive(Clone, Debug, PartialEq)]
pub struct FixedSizeVirtualScrollStrategy {
    item_size: Pixels,
    min_buffer_px: Pixels,
    max_buffer_px: Pixels,
    attached: bool,
    rendered_range: Range<usize>,
    content_offset: Pixels,
}

impl FixedSizeVirtualScrollStrategy {
    /// Creates a fixed-size strategy with Angular CDK default `100px`/`200px` buffers.
    pub fn new(item_size: Pixels) -> Self {
        Self::with_buffers(item_size, DEFAULT_MIN_BUFFER_PX, DEFAULT_MAX_BUFFER_PX)
    }

    /// Creates a fixed-size strategy with explicit `min_buffer_px` and `max_buffer_px` hysteresis.
    pub fn with_buffers(item_size: Pixels, min_buffer_px: Pixels, max_buffer_px: Pixels) -> Self {
        let min_buf = min_buffer_px.max(px(0.));
        let max_buf = max_buffer_px.max(min_buf);
        Self {
            item_size: item_size.max(px(1.)),
            min_buffer_px: min_buf,
            max_buffer_px: max_buf,
            attached: false,
            rendered_range: 0..0,
            content_offset: px(0.),
        }
    }

    /// Updates `item_size` and buffer thresholds, keeping `max_buffer_px >= min_buffer_px`.
    pub fn update_item_and_buffer_size(
        &mut self,
        item_size: Pixels,
        min_buffer_px: Pixels,
        max_buffer_px: Pixels,
    ) {
        self.item_size = item_size.max(px(1.));
        self.min_buffer_px = min_buffer_px.max(px(0.));
        self.max_buffer_px = max_buffer_px.max(self.min_buffer_px);
    }

    /// Configured uniform item size along the scroll axis.
    pub const fn item_size(&self) -> Pixels {
        self.item_size
    }

    /// Minimum buffer preserved before re-expanding the rendered range.
    pub const fn min_buffer_px(&self) -> Pixels {
        self.min_buffer_px
    }

    /// Maximum buffer expanded around the visible viewport when the range updates.
    pub const fn max_buffer_px(&self) -> Pixels {
        self.max_buffer_px
    }

    /// Converts GPUI's negative scroll handle offset into a non-negative scrolled distance.
    pub fn positive_offset_from_handle(handle: &ScrollHandle, axis: Axis) -> Pixels {
        let raw = handle.offset();
        match axis {
            Axis::Vertical => (-raw.y).max(px(0.)),
            Axis::Horizontal => (-raw.x).max(px(0.)),
        }
    }

    /// Returns a full layout snapshot (`rendered_range`, leading offset, total height, trailing spacer).
    pub fn snapshot(&self, total_items: usize) -> VirtualScrollSnapshot {
        let total_content_size = self.measure_total_content_size(total_items);
        let rendered_end_px = self.offset_for_index(self.rendered_range.end.min(total_items));
        let trailing_spacer_size = (total_content_size - rendered_end_px).max(px(0.));
        VirtualScrollSnapshot {
            rendered_range: self.rendered_range.clone(),
            content_offset: self.content_offset,
            total_content_size,
            trailing_spacer_size,
        }
    }

    fn update_rendered_range(
        &mut self,
        scroll_offset: Pixels,
        viewport_extent: Pixels,
        total_items: usize,
        force_recompute: bool,
    ) -> Range<usize> {
        if total_items == 0 || viewport_extent <= px(0.) {
            self.rendered_range = 0..0;
            self.content_offset = px(0.);
            return self.rendered_range.clone();
        }

        let item_px = f32::from(self.item_size).max(1.0);
        let total_content_px = item_px * total_items as f32;
        let viewport_px = f32::from(viewport_extent).max(0.0);
        let max_scroll_px = (total_content_px - viewport_px).max(0.0);
        let clamped_offset_px = f32::from(scroll_offset).clamp(0.0, max_scroll_px);

        let first_visible = (clamped_offset_px / item_px).floor() as usize;
        let visible_end_px = clamped_offset_px + viewport_px;
        let last_visible = ((visible_end_px / item_px).ceil() as usize).min(total_items);

        let prev_start = self.rendered_range.start.min(total_items);
        let prev_end = self.rendered_range.end.min(total_items);
        let rendered_start_px = prev_start as f32 * item_px;
        let rendered_end_px = prev_end as f32 * item_px;

        let start_buffer = clamped_offset_px - rendered_start_px;
        let end_buffer = rendered_end_px - visible_end_px;
        let min_buf = f32::from(self.min_buffer_px);

        let has_valid_prev = !force_recompute && prev_start < prev_end;
        let start_ok = prev_start == 0 || start_buffer + SCROLL_EPSILON_PX >= min_buf;
        let end_ok = prev_end == total_items || end_buffer + SCROLL_EPSILON_PX >= min_buf;

        if has_valid_prev && start_ok && end_ok {
            self.rendered_range = prev_start..prev_end;
            self.content_offset = px(rendered_start_px);
            return self.rendered_range.clone();
        }

        let buffer_items = (f32::from(self.max_buffer_px) / item_px).ceil() as usize;
        let next_start = first_visible.saturating_sub(buffer_items);
        let next_end = (last_visible + buffer_items).min(total_items);

        self.rendered_range = next_start..next_end;
        self.content_offset = self.offset_for_index(next_start);
        self.rendered_range.clone()
    }
}

impl VirtualScrollStrategy for FixedSizeVirtualScrollStrategy {
    fn attach(&mut self, total_items: usize, viewport_extent: Pixels) {
        self.attached = true;
        self.update_rendered_range(px(0.), viewport_extent, total_items, true);
    }

    fn detach(&mut self) {
        self.attached = false;
        self.rendered_range = 0..0;
        self.content_offset = px(0.);
    }

    fn is_attached(&self) -> bool {
        self.attached
    }

    fn on_content_scrolled(
        &mut self,
        scroll_offset: Pixels,
        viewport_extent: Pixels,
        total_items: usize,
    ) -> Range<usize> {
        self.update_rendered_range(scroll_offset, viewport_extent, total_items, false)
    }

    fn on_data_length_changed(
        &mut self,
        total_items: usize,
        viewport_extent: Pixels,
        scroll_offset: Pixels,
    ) -> Range<usize> {
        self.update_rendered_range(scroll_offset, viewport_extent, total_items, true)
    }

    fn on_content_rendered(
        &mut self,
        total_items: usize,
        viewport_extent: Pixels,
        scroll_offset: Pixels,
    ) -> Range<usize> {
        self.update_rendered_range(scroll_offset, viewport_extent, total_items, false)
    }

    fn measure_total_content_size(&self, total_items: usize) -> Pixels {
        self.item_size * total_items as f32
    }

    fn offset_for_index(&self, index: usize) -> Pixels {
        self.item_size * index as f32
    }

    fn index_for_offset(&self, offset: Pixels) -> usize {
        if offset <= px(0.) {
            return 0;
        }
        let item_px = f32::from(self.item_size).max(1.0);
        (f32::from(offset) / item_px).floor() as usize
    }

    fn rendered_range(&self) -> Range<usize> {
        self.rendered_range.clone()
    }

    fn content_offset(&self) -> Pixels {
        self.content_offset
    }

    fn scroll_to_index_offset(
        &self,
        index: usize,
        viewport_extent: Pixels,
        total_items: usize,
        current_offset: Pixels,
    ) -> Pixels {
        if total_items == 0 {
            return px(0.);
        }
        let clamped_ix = index.min(total_items - 1);
        let item_top = self.offset_for_index(clamped_ix);
        let item_bottom = item_top + self.item_size;
        let max_offset =
            (self.measure_total_content_size(total_items) - viewport_extent).max(px(0.));
        let cur = current_offset.clamp(px(0.), max_offset);
        if item_top < cur {
            item_top.clamp(px(0.), max_offset)
        } else if item_bottom > cur + viewport_extent {
            (item_bottom - viewport_extent).clamp(px(0.), max_offset)
        } else {
            cur
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, ScrollDelta, TestAppContext, size};
    use std::cell::Cell;

    #[test]
    fn fixed_size_virtual_scroll_strategy_applies_hysteresis_and_index_math() {
        let mut strategy = FixedSizeVirtualScrollStrategy::with_buffers(px(20.), px(40.), px(80.));
        strategy.attach(100, px(100.));
        assert!(strategy.is_attached());
        // Visible: 0..5 (0..100px), max buffer: 4 items -> 0..9
        assert_eq!(strategy.rendered_range(), 0..9);
        assert_eq!(strategy.content_offset(), px(0.));
        assert_eq!(strategy.measure_total_content_size(100), px(2000.));

        // Scrolling 20px leaves 60px end buffer (>= 40px min), so range does not thrash.
        let r1 = strategy.on_content_scrolled(px(20.), px(100.), 100);
        assert_eq!(r1, 0..9);

        // Scrolling to 60px leaves only 20px end buffer (< 40px min), expanding to visible (3..8) +/- 4 -> 0..12.
        let r2 = strategy.on_content_scrolled(px(60.), px(100.), 100);
        assert_eq!(r2, 0..12);

        // Deep scroll shifts content_offset and preserves trailing spacer invariant.
        let r3 = strategy.on_content_scrolled(px(400.), px(100.), 100);
        assert_eq!(r3, 16..29);
        let snap = strategy.snapshot(100);
        assert_eq!(snap.content_offset, px(320.));
        assert_eq!(snap.total_content_size, px(2000.));
        assert_eq!(snap.trailing_spacer_size, px(2000. - 29. * 20.));

        assert_eq!(strategy.index_for_offset(px(45.)), 2);
        assert_eq!(
            strategy.scroll_to_index_offset(10, px(100.), 100, px(0.)),
            px(120.)
        );

        let shrunk = strategy.on_data_length_changed(5, px(100.), px(0.));
        assert_eq!(shrunk, 0..5);
        strategy.detach();
        assert!(!strategy.is_attached());
        assert_eq!(strategy.rendered_range(), 0..0);
    }

    #[test]
    fn viewport_ruler_and_scroll_dispatcher_track_subscriptions_with_raii() {
        let mut ruler = ViewportRuler::new();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let seen_cb = Rc::clone(&seen);
        let sub = ruler.on_change(move |rect| seen_cb.borrow_mut().push(rect.width));
        assert_eq!(ruler.listener_count(), 1);
        assert!(ruler.record_size(size(px(800.), px(600.))));
        assert!(!ruler.record_size(size(px(800.), px(600.))));
        assert!(ruler.record_size(size(px(1024.), px(768.))));
        assert_eq!(*seen.borrow(), vec![px(800.), px(1024.)]);
        drop(sub);
        assert_eq!(ruler.listener_count(), 0);

        let mut dispatcher = ScrollDispatcher::new();
        let hits = Rc::new(Cell::new(0));
        let hits_cb = Rc::clone(&hits);
        let scroll_sub = dispatcher.on_scrolled(move |_, _| hits_cb.set(hits_cb.get() + 1));
        let token = dispatcher.register("main-list", ScrollHandle::new());
        assert_eq!(dispatcher.len(), 1);
        dispatcher.scrolled(Some(&ElementId::from("main-list")));
        assert_eq!(hits.get(), 1);
        drop(token);
        assert!(dispatcher.is_empty());
        drop(scroll_sub);
    }

    #[gpui_kit::test]
    fn cdk_scrollable_and_viewport_ruler_integrate_with_gpui_window(cx: &mut TestAppContext) {
        struct ScrollHarness {
            handle: ScrollHandle,
        }
        impl Render for ScrollHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                CdkScrollable::new("cdk-scroll-root", self.handle.clone())
                    .w(px(200.))
                    .h(px(100.))
                    .child(div().w_full().h(px(400.)))
            }
        }

        cx.update(gpui_kit::init);
        let hits = Rc::new(Cell::new(0));
        let hits_sub = Rc::clone(&hits);
        let _sub = cx.update(|cx| {
            ScrollDispatcher::ensure(cx);
            cx.global_mut::<ScrollDispatcher>()
                .on_scrolled(move |id, _| {
                    if id == &ElementId::from("cdk-scroll-root") {
                        hits_sub.set(hits_sub.get() + 1);
                    }
                })
        });

        let (window, _) =
            crate::test_support::open_test_window(cx, Some(size(px(320.), px(240.))), |_, cx| {
                cx.new(|_| ScrollHarness {
                    handle: ScrollHandle::new(),
                })
            });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                ViewportRuler::viewport_size(window),
                size(px(320.), px(240.))
            );
            assert!(
                cx.global::<ScrollDispatcher>()
                    .contains(&ElementId::from("cdk-scroll-root"))
            );
            window.scroll(
                "cdk-scroll-root",
                ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-24.))),
                cx,
            );
            window.render_frame(cx);
            assert!(hits.get() >= 1);
        })
        .unwrap();
    }
}
