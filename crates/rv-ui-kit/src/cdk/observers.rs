//! Headless layout & content observation primitives: [`BoundsObserver`], [`ResizeObserver`],
//! and [`ContentObserver`].
//!
//! [`BoundsObserver`] encapsulates GPUI's `prepaint`/`paint` bounds measurement inside `rv-ui-kit`
//! so downstream views and components never need raw GPUI canvas calls.

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use gpui_kit::{
    AnyElement, App, Bounds, Context, Element, ElementId, Entity, GlobalElementId,
    InspectorElementId, LayoutId, ParentElement, Pixels, Refineable as _, SharedString, Size,
    Style, StyleRefinement, Styled, Subscription, Window,
};

type BoundsCallback = Box<dyn FnOnce(Bounds<Pixels>, &mut Window, &mut App)>;

/// Headless GPUI element encapsulating prepaint/paint layout bounds measurement.
///
/// Can act either as a zero-paint bounds probe (`.absolute().inset_0()` or `.w_0().h_0()`)
/// or wrap child elements without altering layout or introducing raw GPUI canvas sites.
pub struct BoundsObserver {
    id: Option<ElementId>,
    style: StyleRefinement,
    children: Vec<AnyElement>,
    bounds_slot: Option<Rc<Cell<Option<Bounds<Pixels>>>>>,
    on_bounds: Option<BoundsCallback>,
    on_paint: Option<BoundsCallback>,
}

impl std::fmt::Debug for BoundsObserver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoundsObserver")
            .field("id", &self.id)
            .field("children", &self.children.len())
            .finish_non_exhaustive()
    }
}

impl Default for BoundsObserver {
    fn default() -> Self {
        Self::new()
    }
}

impl BoundsObserver {
    /// Creates an empty [`BoundsObserver`] element.
    pub fn new() -> Self {
        Self {
            id: None,
            style: StyleRefinement::default(),
            children: Vec::new(),
            bounds_slot: None,
            on_bounds: None,
            on_paint: None,
        }
    }

    /// Creates a [`BoundsObserver`] invoking `on_bounds` during prepaint with resolved `Bounds<Pixels>`.
    pub fn measure(
        on_bounds: impl FnOnce(Bounds<Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self::new().on_bounds(on_bounds)
    }

    /// Creates a [`BoundsObserver`] writing resolved prepaint `Bounds<Pixels>` into `slot`.
    pub fn track(slot: Rc<Cell<Option<Bounds<Pixels>>>>) -> Self {
        Self::new().track_bounds(slot)
    }

    /// Assigns an optional [`ElementId`] to this observer element.
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Stores resolved prepaint `Bounds<Pixels>` into `slot` on every frame.
    pub fn track_bounds(mut self, slot: Rc<Cell<Option<Bounds<Pixels>>>>) -> Self {
        self.bounds_slot = Some(slot);
        self
    }

    /// Registers a callback invoked during `prepaint` with the element's resolved `Bounds<Pixels>`.
    pub fn on_bounds(
        mut self,
        callback: impl FnOnce(Bounds<Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_bounds = Some(Box::new(callback));
        self
    }

    /// Registers a callback invoked during `paint` with the element's resolved `Bounds<Pixels>`.
    pub fn on_paint(
        mut self,
        callback: impl FnOnce(Bounds<Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_paint = Some(Box::new(callback));
        self
    }
}

impl Styled for BoundsObserver {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for BoundsObserver {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl Element for BoundsObserver {
    type RequestLayoutState = Style;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        self.id.clone()
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.refine(&self.style);
        let child_layouts: Vec<LayoutId> = self
            .children
            .iter_mut()
            .map(|child| child.request_layout(window, cx))
            .collect();
        let layout_id = window.request_layout(style.clone(), child_layouts, cx);
        (layout_id, style)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        if let Some(slot) = &self.bounds_slot {
            slot.set(Some(bounds));
        }
        if let Some(on_bounds) = self.on_bounds.take() {
            on_bounds(bounds, window, cx);
        }
        for child in &mut self.children {
            child.prepaint(window, cx);
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        style: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        style.paint(bounds, window, cx, |window, cx| {
            for child in &mut self.children {
                child.paint(window, cx);
            }
            if let Some(on_paint) = self.on_paint.take() {
                on_paint(bounds, window, cx);
            }
        });
    }
}

type ResizeListener = Rc<dyn Fn(Size<Pixels>)>;

/// Tracks container or window size changes and fires only when `Size<Pixels>` actually changes.
#[derive(Clone, Default)]
pub struct ResizeObserver {
    last_size: Option<Size<Pixels>>,
    next_listener_id: u64,
    listeners: Vec<(u64, ResizeListener)>,
}

impl std::fmt::Debug for ResizeObserver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResizeObserver")
            .field("last_size", &self.last_size)
            .field("listener_count", &self.listeners.len())
            .finish()
    }
}

impl ResizeObserver {
    /// Creates a new [`ResizeObserver`] with no recorded size yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the last observed size, if any.
    pub const fn last_size(&self) -> Option<Size<Pixels>> {
        self.last_size
    }

    /// Resets cached size so the next [`Self::update`] treats the size as newly observed.
    pub fn reset(&mut self) {
        self.last_size = None;
    }

    /// Updates cached size and returns `Some(size)` + notifies listeners only when `size` changed.
    pub fn update(&mut self, size: Size<Pixels>) -> Option<Size<Pixels>> {
        if self.last_size == Some(size) {
            return None;
        }
        self.last_size = Some(size);
        let snapshot: Vec<_> = self.listeners.iter().map(|(_, cb)| Rc::clone(cb)).collect();
        for cb in snapshot {
            cb(size);
        }
        Some(size)
    }

    /// Registers a listener invoked whenever [`Self::update`] detects a size change.
    pub fn on_resize(&mut self, listener: impl Fn(Size<Pixels>) + 'static) -> u64 {
        let id = self.next_listener_id;
        self.next_listener_id = self.next_listener_id.wrapping_add(1).max(1);
        self.listeners.push((id, Rc::new(listener)));
        id
    }

    /// Unregisters a previously registered listener id.
    pub fn remove_listener(&mut self, id: u64) -> bool {
        let before = self.listeners.len();
        self.listeners.retain(|(entry_id, _)| *entry_id != id);
        self.listeners.len() != before
    }

    /// Builds a [`BoundsObserver`] element that invokes `on_resize` only when resolved `bounds.size`
    /// differs from `slot`.
    pub fn element(
        slot: Rc<Cell<Option<Size<Pixels>>>>,
        on_resize: impl FnOnce(Size<Pixels>, &mut Window, &mut App) + 'static,
    ) -> BoundsObserver {
        BoundsObserver::measure(move |bounds, window, cx| {
            if slot.get() != Some(bounds.size) {
                slot.set(Some(bounds.size));
                on_resize(bounds.size, window, cx);
            }
        })
    }

    /// Subscribes to window viewport size changes via `cx.observe_window_bounds`, firing only when
    /// `window.viewport_size()` changed.
    pub fn observe_window<V: 'static>(
        window: &mut Window,
        cx: &mut Context<V>,
        mut on_resize: impl FnMut(&mut V, Size<Pixels>, &mut Window, &mut Context<V>) + 'static,
    ) -> Subscription {
        let mut last = Some(window.viewport_size());
        cx.observe_window_bounds(window, move |view, window, cx| {
            let current = window.viewport_size();
            if last != Some(current) {
                last = Some(current);
                on_resize(view, current, window, cx);
            }
        })
    }
}

type ContentListener<T> = Rc<dyn Fn(&T)>;

/// Tracks value/fingerprint mutations across frames or updates and notifies listeners on change.
pub struct ContentObserver<T: 'static = u64> {
    last: Option<T>,
    revision: u64,
    next_listener_id: u64,
    listeners: Vec<(u64, ContentListener<T>)>,
}

impl<T: Clone + 'static> Clone for ContentObserver<T> {
    fn clone(&self) -> Self {
        Self {
            last: self.last.clone(),
            revision: self.revision,
            next_listener_id: self.next_listener_id,
            listeners: self.listeners.clone(),
        }
    }
}

impl<T: std::fmt::Debug + 'static> std::fmt::Debug for ContentObserver<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContentObserver")
            .field("last", &self.last)
            .field("revision", &self.revision)
            .field("listener_count", &self.listeners.len())
            .finish()
    }
}

impl<T: PartialEq + Clone + 'static> Default for ContentObserver<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: PartialEq + Clone + 'static> ContentObserver<T> {
    /// Creates an empty [`ContentObserver`].
    pub fn new() -> Self {
        Self {
            last: None,
            revision: 0,
            next_listener_id: 1,
            listeners: Vec::new(),
        }
    }

    /// Creates a [`ContentObserver`] seeded with `initial` at revision `1`.
    pub fn with_initial(initial: T) -> Self {
        Self {
            last: Some(initial),
            revision: 1,
            next_listener_id: 1,
            listeners: Vec::new(),
        }
    }

    /// Returns the last observed content fingerprint/value, if any.
    pub fn last(&self) -> Option<&T> {
        self.last.as_ref()
    }

    /// Number of observed content mutations since creation (or last [`Self::reset`]).
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Clears the last observed value.
    pub fn reset(&mut self) {
        self.last = None;
    }

    /// Compares `current` against the previous value; returns `true` and notifies listeners if changed.
    pub fn check(&mut self, current: T) -> bool {
        if self.last.as_ref() == Some(&current) {
            return false;
        }
        self.last = Some(current.clone());
        self.revision = self.revision.wrapping_add(1);
        let snapshot: Vec<_> = self.listeners.iter().map(|(_, cb)| Rc::clone(cb)).collect();
        for cb in snapshot {
            cb(&current);
        }
        true
    }

    /// Registers a listener invoked whenever [`Self::check`] observes a changed value.
    pub fn on_change(&mut self, listener: impl Fn(&T) + 'static) -> u64 {
        let id = self.next_listener_id;
        self.next_listener_id = self.next_listener_id.wrapping_add(1).max(1);
        self.listeners.push((id, Rc::new(listener)));
        id
    }

    /// Removes a listener registered by [`Self::on_change`].
    pub fn remove_listener(&mut self, id: u64) -> bool {
        let before = self.listeners.len();
        self.listeners.retain(|(entry_id, _)| *entry_id != id);
        self.listeners.len() != before
    }
}

impl ContentObserver<u64> {
    /// Computes a deterministic fingerprint hash for a slice of hashable items.
    pub fn hash_slice<I: Hash>(items: &[I]) -> u64 {
        let mut hasher = DefaultHasher::new();
        items.len().hash(&mut hasher);
        for item in items {
            item.hash(&mut hasher);
        }
        hasher.finish()
    }

    /// Subscribes to mutations of an arbitrary GPUI [`Entity<E>`] using `cx.observe`.
    pub fn observe_entity<E: 'static, V: 'static>(
        entity: &Entity<E>,
        cx: &mut Context<V>,
        callback: impl FnMut(&mut V, Entity<E>, &mut Context<V>) + 'static,
    ) -> Subscription {
        cx.observe(entity, callback)
    }

    /// Runs `on_change` during render when a keyed `fingerprint` differs from the prior frame.
    pub fn check_in_window<T: PartialEq + Clone + 'static>(
        id: impl Into<ElementId>,
        fingerprint: T,
        window: &mut Window,
        cx: &mut App,
        on_change: impl FnOnce(&T, &mut Window, &mut App),
    ) -> bool {
        let key = SharedString::from(format!("cdk-content-observer:{:?}", id.into()));
        let state = window.use_keyed_state(key, cx, |_, _| RefCell::new(None::<T>));
        let changed = state.read(cx).borrow().as_ref() != Some(&fingerprint);
        if changed {
            *state.read(cx).borrow_mut() = Some(fingerprint.clone());
            on_change(&fingerprint, window, cx);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AppContext as _, Context, IntoElement, Render, TestAppContext, div, px, size};

    #[test]
    fn resize_and_content_observers_fire_only_on_actual_changes() {
        let mut resize = ResizeObserver::new();
        let resizes = Rc::new(RefCell::new(Vec::new()));
        let r_ref = Rc::clone(&resizes);
        let rid = resize.on_resize(move |sz| r_ref.borrow_mut().push(sz));

        let s1 = size(px(320.), px(200.));
        let s2 = size(px(640.), px(200.));
        assert_eq!(resize.update(s1), Some(s1));
        assert_eq!(resize.update(s1), None);
        assert_eq!(resize.update(s2), Some(s2));
        assert_eq!(resize.last_size(), Some(s2));
        resize.reset();
        assert_eq!(resize.last_size(), None);
        assert!(resize.remove_listener(rid));
        assert_eq!(resizes.borrow().as_slice(), &[s1, s2]);

        let mut content = ContentObserver::new();
        let changes = Rc::new(RefCell::new(Vec::<u64>::new()));
        let c_ref = Rc::clone(&changes);
        let cid = content.on_change(move |hash| c_ref.borrow_mut().push(*hash));

        let h1 = ContentObserver::hash_slice(&["a", "b"]);
        let h2 = ContentObserver::hash_slice(&["a", "b", "c"]);
        assert!(content.check(h1));
        assert!(!content.check(h1));
        assert!(content.check(h2));
        assert_eq!(content.revision(), 2);
        assert!(content.remove_listener(cid));
        assert_eq!(changes.borrow().as_slice(), &[h1, h2]);
    }

    #[gpui_kit::test]
    fn bounds_resize_and_content_observers_measure_gpui_layout(cx: &mut TestAppContext) {
        struct ProbeView {
            box_w: Pixels,
            label_count: usize,
            measured_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
            painted_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
            resize_slot: Rc<Cell<Option<Size<Pixels>>>>,
            resize_events: Rc<RefCell<Vec<Size<Pixels>>>>,
            content_changes: Rc<Cell<usize>>,
        }

        impl Render for ProbeView {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let count = self.label_count;
                let changes = Rc::clone(&self.content_changes);
                ContentObserver::check_in_window("items-fp", count, window, cx, move |_, _, _| {
                    changes.set(changes.get() + 1);
                });

                let resize_events = Rc::clone(&self.resize_events);
                let painted = Rc::clone(&self.painted_bounds);

                div().size_full().child(
                    BoundsObserver::track(Rc::clone(&self.measured_bounds))
                        .on_paint(move |bounds, _, _| painted.set(Some(bounds)))
                        .w(self.box_w)
                        .h(px(48.))
                        .child(
                            ResizeObserver::element(
                                Rc::clone(&self.resize_slot),
                                move |sz, _, _| {
                                    resize_events.borrow_mut().push(sz);
                                },
                            )
                            .size_full(),
                        ),
                )
            }
        }

        let measured_bounds = Rc::new(Cell::new(None));
        let painted_bounds = Rc::new(Cell::new(None));
        let resize_slot = Rc::new(Cell::new(None));
        let resize_events = Rc::new(RefCell::new(Vec::new()));
        let content_changes = Rc::new(Cell::new(0));

        let m_clone = Rc::clone(&measured_bounds);
        let p_clone = Rc::clone(&painted_bounds);
        let rs_clone = Rc::clone(&resize_slot);
        let re_clone = Rc::clone(&resize_events);
        let cc_clone = Rc::clone(&content_changes);

        let (window, entity) = crate::test_support::open_test_window(
            cx,
            Some(size(px(400.), px(200.))),
            move |_, cx| {
                cx.new(move |_| ProbeView {
                    box_w: px(120.),
                    label_count: 1,
                    measured_bounds: m_clone,
                    painted_bounds: p_clone,
                    resize_slot: rs_clone,
                    resize_events: re_clone,
                    content_changes: cc_clone,
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                measured_bounds.get().map(|b| b.size),
                Some(size(px(120.), px(48.)))
            );
            assert_eq!(
                painted_bounds.get().map(|b| b.size),
                Some(size(px(120.), px(48.)))
            );
            assert_eq!(
                resize_events.borrow().as_slice(),
                &[size(px(120.), px(48.))]
            );
            assert_eq!(content_changes.get(), 1);

            // Second frame without changing size or fingerprint: zero new events.
            window.render_frame(cx);
            assert_eq!(resize_events.borrow().len(), 1);
            assert_eq!(content_changes.get(), 1);

            // Mutate box width and content count.
            entity.update(cx, |v, cx| {
                v.box_w = px(220.);
                v.label_count = 2;
                cx.notify();
            });
            window.render_frame(cx);
            assert_eq!(
                measured_bounds.get().map(|b| b.size),
                Some(size(px(220.), px(48.)))
            );
            assert_eq!(
                resize_events.borrow().as_slice(),
                &[size(px(120.), px(48.)), size(px(220.), px(48.))]
            );
            assert_eq!(content_changes.get(), 2);
        })
        .unwrap();

        // Window-level ResizeObserver test.
        struct WinResizeView {
            _sub: Subscription,
        }
        impl Render for WinResizeView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full()
            }
        }
        let win_sizes = Rc::new(RefCell::new(Vec::new()));
        let win_sizes_view = Rc::clone(&win_sizes);
        let (rw_window, _) = crate::test_support::open_test_window(
            cx,
            Some(size(px(500.), px(300.))),
            move |window, cx| {
                cx.new(|cx| {
                    let cb_sizes = Rc::clone(&win_sizes_view);
                    let _sub = ResizeObserver::observe_window(window, cx, move |_, sz, _, _| {
                        cb_sizes.borrow_mut().push(sz);
                    });
                    WinResizeView { _sub }
                })
            },
        );
        cx.simulate_window_resize(rw_window, size(px(500.), px(300.)));
        assert!(win_sizes.borrow().is_empty());
        cx.simulate_window_resize(rw_window, size(px(720.), px(480.)));
        assert_eq!(win_sizes.borrow().as_slice(), &[size(px(720.), px(480.))]);
    }
}
