//! Headless Angular CDK-style drag-and-drop primitives with window-wide pointer capture.

use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::base::{ElementExt as _, StyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, Element, ElementId, Entity, FocusHandle, Global, GlobalElementId,
    InspectorElementId, IntoElement, KeyDownEvent, LayoutId, MouseButton, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Point, RenderOnce, Size, StyleRefinement, Styled, Window,
    div, point, px,
};

const DEFAULT_DRAG_THRESHOLD_PX: f32 = 4.0;

/// Moves an item within `array` from `from_index` to `to_index`, clamping indices to bounds.
pub fn move_item_in_array<T>(array: &mut [T], from_index: usize, to_index: usize) {
    if array.len() <= 1 {
        return;
    }
    let from = from_index.min(array.len() - 1);
    let to = to_index.min(array.len() - 1);
    if from == to {
        return;
    }
    if from < to {
        array[from..=to].rotate_left(1);
    } else {
        array[to..=from].rotate_right(1);
    }
}

/// Transfers an item from `current_array[current_index]` into `target_array` at `target_index`.
pub fn transfer_array_item<T>(
    current_array: &mut Vec<T>,
    target_array: &mut Vec<T>,
    current_index: usize,
    target_index: usize,
) {
    if current_array.is_empty() {
        return;
    }
    let from = current_index.min(current_array.len() - 1);
    let item = current_array.remove(from);
    let to = target_index.min(target_array.len());
    target_array.insert(to, item);
}

/// Clones `current_array[current_index]` into `target_array` at `target_index`.
pub fn copy_array_item<T: Clone>(
    current_array: &[T],
    target_array: &mut Vec<T>,
    current_index: usize,
    target_index: usize,
) {
    if current_array.is_empty() {
        return;
    }
    let from = current_index.min(current_array.len() - 1);
    let item = current_array[from].clone();
    let to = target_index.min(target_array.len());
    target_array.insert(to, item);
}

/// Axis lock applied to drag translation and drop-list orientation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DragAxis {
    #[default]
    Free,
    Horizontal,
    Vertical,
}

impl DragAxis {
    /// Masks `delta` according to this axis lock.
    pub fn constrain_delta(self, delta: Point<Pixels>) -> Point<Pixels> {
        match self {
            Self::Free => delta,
            Self::Horizontal => point(delta.x, px(0.)),
            Self::Vertical => point(px(0.), delta.y),
        }
    }

    /// Returns a pointer position constrained along `self` relative to `origin`.
    pub fn constrain_pointer(self, origin: Point<Pixels>, pointer: Point<Pixels>) -> Point<Pixels> {
        let delta = self.constrain_delta(pointer - origin);
        origin + delta
    }

    /// Clamps a top-left element origin inside `container` for `item_size`.
    pub fn clamp_origin_to_bounds(
        origin: Point<Pixels>,
        container: Bounds<Pixels>,
        item_size: Size<Pixels>,
    ) -> Point<Pixels> {
        let max_x = (container.right() - item_size.width).max(container.left());
        let max_y = (container.bottom() - item_size.height).max(container.top());
        point(
            origin.x.clamp(container.left(), max_x),
            origin.y.clamp(container.top(), max_y),
        )
    }
}

type DragMoveCallback = Box<dyn Fn(&MouseMoveEvent, &mut Window, &mut App)>;
type DragUpCallback = Box<dyn Fn(&MouseUpEvent, &mut Window, &mut App)>;

/// Zero-layout element registering window-level capture listeners for mouse move and release
/// so active drags continue smoothly when the pointer leaves the source element's hitbox.
///
/// Keeps exact API compatibility with `crate::interaction::drag_precision::WindowDragCapture`.
pub struct WindowDragCapture {
    on_move: Option<DragMoveCallback>,
    on_up: Option<DragUpCallback>,
}

impl std::fmt::Debug for WindowDragCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowDragCapture").finish_non_exhaustive()
    }
}

impl WindowDragCapture {
    /// Creates a window-wide capture listener pair for pointer movement and release.
    pub fn new(
        on_move: impl Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static,
        on_up: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            on_move: Some(Box::new(on_move)),
            on_up: Some(Box::new(on_up)),
        }
    }
}

impl Element for WindowDragCapture {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (
            div().size_0().into_any_element().request_layout(window, cx),
            (),
        )
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) {
        if let Some(on_move) = self.on_move.take() {
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                if phase.capture() {
                    on_move(ev, window, cx);
                }
            });
        }
        if let Some(on_up) = self.on_up.take() {
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                if phase.capture() {
                    on_up(ev, window, cx);
                }
            });
        }
    }
}

/// Payload passed to [`CdkDropList::on_dropped`] when a drag completes over an eligible container.
#[derive(Clone, Debug, PartialEq)]
pub struct CdkDragDrop<T> {
    pub item: T,
    pub previous_index: usize,
    pub current_index: usize,
    pub previous_container: Option<ElementId>,
    pub container: ElementId,
    pub is_pointer_over_container: bool,
    pub distance: Point<Pixels>,
}

/// Live pointer movement event emitted while dragging.
#[derive(Clone, Debug, PartialEq)]
pub struct CdkDragMove<T> {
    pub item: T,
    pub source_index: usize,
    pub source_container: Option<ElementId>,
    pub pointer_position: Point<Pixels>,
    pub distance: Point<Pixels>,
}

/// Coordinates a shared group of interconnected [`CdkDropList`] containers.
#[derive(Clone)]
pub struct CdkDropListGroup {
    id: ElementId,
    members: Rc<RefCell<Vec<ElementId>>>,
    disabled: Rc<RefCell<bool>>,
}

impl std::fmt::Debug for CdkDropListGroup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdkDropListGroup")
            .field("id", &self.id)
            .field("members", &self.members.borrow().len())
            .finish()
    }
}

impl CdkDropListGroup {
    /// Creates a new drop-list group identified by `id`.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            members: Rc::new(RefCell::new(Vec::new())),
            disabled: Rc::new(RefCell::new(false)),
        }
    }

    /// Returns this group's identifier.
    pub fn id(&self) -> &ElementId {
        &self.id
    }

    /// Registers `list_id` in this group if not already present.
    pub fn register(&self, list_id: impl Into<ElementId>) {
        let list_id = list_id.into();
        let mut members = self.members.borrow_mut();
        if !members.contains(&list_id) {
            members.push(list_id);
        }
    }

    /// Removes `list_id` from this group.
    pub fn unregister(&self, list_id: &ElementId) {
        self.members.borrow_mut().retain(|id| id != list_id);
    }

    /// Returns `true` when `list_id` belongs to this group.
    pub fn contains(&self, list_id: &ElementId) -> bool {
        self.members.borrow().contains(list_id)
    }

    /// Snapshot of all member drop-list IDs.
    pub fn lists(&self) -> Vec<ElementId> {
        self.members.borrow().clone()
    }

    /// Enables or disables drops across the entire group.
    pub fn set_disabled(&self, disabled: bool) {
        *self.disabled.borrow_mut() = disabled;
    }

    /// Whether the group is disabled.
    pub fn is_disabled(&self) -> bool {
        *self.disabled.borrow()
    }

    /// Returns `true` when `from` and `to` both belong to this enabled group.
    pub fn can_transfer(&self, from: &ElementId, to: &ElementId) -> bool {
        !self.is_disabled() && self.contains(from) && self.contains(to)
    }
}

struct DropContext {
    payload: Rc<dyn Any>,
    previous_index: usize,
    current_index: usize,
    previous_container: Option<ElementId>,
    distance: Point<Pixels>,
    over: bool,
}

type AnyEnterPredicate = Rc<dyn Fn(&dyn Any, usize) -> bool>;
type AnyDropDispatcher = Rc<dyn Fn(DropContext, &mut Window, &mut App)>;
type DragEndedCallback = Rc<dyn Fn(bool, Point<Pixels>, &mut Window, &mut App)>;
type DragMovedAnyCallback = Rc<dyn Fn(Point<Pixels>, Point<Pixels>, &mut Window, &mut App)>;
type DragStartedAnyCallback = Rc<dyn Fn(&mut Window, &mut App)>;
type ListHoverCallback = Rc<dyn Fn(&ElementId, usize, &mut Window, &mut App)>;

#[derive(Clone, Default)]
struct ErasedDragCallbacks {
    started: Option<DragStartedAnyCallback>,
    moved: Option<DragMovedAnyCallback>,
    ended: Option<DragEndedCallback>,
}

#[derive(Clone)]
struct DropListConfig {
    list_id: ElementId,
    orientation: DragAxis,
    disabled: bool,
    sorting_disabled: bool,
    connected_to: Vec<ElementId>,
    group: Option<CdkDropListGroup>,
    payload_type: TypeId,
    enter_predicate: Option<AnyEnterPredicate>,
    on_drop_dispatch: Option<AnyDropDispatcher>,
    on_entered: Option<ListHoverCallback>,
    on_exited: Option<ListHoverCallback>,
}

struct DragStartSpec<T> {
    drag_id: ElementId,
    data: T,
    source_list_id: Option<ElementId>,
    source_index: usize,
    axis: DragAxis,
    start_pointer: Point<Pixels>,
    boundary_bounds: Option<Bounds<Pixels>>,
    threshold_px: f32,
    callbacks: ErasedDragCallbacks,
}

#[derive(Clone)]
struct DropListRecord {
    bounds: Bounds<Pixels>,
    item_bounds: Vec<Bounds<Pixels>>,
    cfg: DropListConfig,
}

struct ActiveDragSession {
    drag_id: ElementId,
    source_list_id: Option<ElementId>,
    source_index: usize,
    axis: DragAxis,
    start_pointer: Point<Pixels>,
    current_pointer: Point<Pixels>,
    delta: Point<Pixels>,
    start_bounds: Option<Bounds<Pixels>>,
    boundary_bounds: Option<Bounds<Pixels>>,
    threshold_px: f32,
    started: bool,
    hover_list_id: Option<ElementId>,
    hover_index: Option<usize>,
    payload_type: TypeId,
    payload: Rc<dyn Any>,
    callbacks: ErasedDragCallbacks,
}

/// Non-generic drag-and-drop coordinator tracking active pointer capture, axis clamping,
/// drop-list bounds, and cross-list transfers.
#[derive(Default)]
pub struct DragDropState {
    active: Option<ActiveDragSession>,
    lists: HashMap<ElementId, DropListRecord>,
    drag_bounds: HashMap<ElementId, Bounds<Pixels>>,
}

impl Global for DragDropState {}

impl std::fmt::Debug for DragDropState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DragDropState")
            .field("is_dragging", &self.is_dragging())
            .field("is_pointer_down", &self.is_pointer_down())
            .field("registered_lists", &self.lists.len())
            .finish()
    }
}

impl DragDropState {
    /// Creates an idle [`DragDropState`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Ensures a global [`DragDropState`] is registered on `cx`.
    pub fn ensure(cx: &mut App) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
        }
    }

    /// Returns `true` once pointer motion has exceeded the drag threshold.
    pub fn is_dragging(&self) -> bool {
        self.active.as_ref().is_some_and(|s| s.started)
    }

    /// Returns `true` while a drag gesture is armed (pressed) or actively dragging.
    pub fn is_pointer_down(&self) -> bool {
        self.active.is_some()
    }

    /// Element ID of the currently pressed or dragged [`CdkDrag`].
    pub fn active_drag_id(&self) -> Option<&ElementId> {
        self.active.as_ref().map(|s| &s.drag_id)
    }

    /// Constrained translation delta from the drag start point.
    pub fn delta(&self) -> Point<Pixels> {
        self.active
            .as_ref()
            .filter(|s| s.started)
            .map_or(point(px(0.), px(0.)), |s| s.delta)
    }

    /// Current top-left origin for a free-drag item based on its measured start bounds + delta.
    pub fn active_origin(&self) -> Option<Point<Pixels>> {
        let session = self.active.as_ref().filter(|s| s.started)?;
        session.start_bounds.map(|b| b.origin + session.delta)
    }

    /// Currently hovered drop list and insertion index, if any.
    pub fn hover_target(&self) -> Option<(&ElementId, usize)> {
        let session = self.active.as_ref().filter(|s| s.started)?;
        let list_id = session.hover_list_id.as_ref()?;
        Some((list_id, session.hover_index.unwrap_or(0)))
    }

    /// Records the measured window bounds of a [`CdkDrag`] element.
    pub fn set_drag_bounds(&mut self, drag_id: impl Into<ElementId>, bounds: Bounds<Pixels>) {
        self.drag_bounds.insert(drag_id.into(), bounds);
    }

    /// Registers or refreshes a [`CdkDropList`] container record.
    fn upsert_drop_list(&mut self, cfg: DropListConfig) {
        if let Some(group) = &cfg.group {
            group.register(cfg.list_id.clone());
        }
        let list_id = cfg.list_id.clone();
        match self.lists.get_mut(&list_id) {
            Some(existing) => existing.cfg = cfg,
            None => {
                self.lists.insert(
                    list_id,
                    DropListRecord {
                        bounds: Bounds::default(),
                        item_bounds: Vec::new(),
                        cfg,
                    },
                );
            }
        }
    }

    /// Updates layout bounds of an already registered drop list during prepaint.
    pub fn update_drop_list_bounds(
        &mut self,
        list_id: &ElementId,
        bounds: Bounds<Pixels>,
        item_bounds: Vec<Bounds<Pixels>>,
    ) {
        if let Some(record) = self.lists.get_mut(list_id) {
            record.bounds = bounds;
            record.item_bounds = item_bounds;
        }
    }

    /// Returns `true` when `source_list_id` is allowed to drop into `target_list_id`.
    pub fn can_accept_from(
        &self,
        source_list_id: Option<&ElementId>,
        target_list_id: &ElementId,
        payload_type: TypeId,
        payload: &dyn Any,
        target_index: usize,
    ) -> bool {
        let Some(target) = self.lists.get(target_list_id) else {
            return false;
        };
        let cfg = &target.cfg;
        if cfg.disabled || cfg.payload_type != payload_type {
            return false;
        }
        if cfg
            .group
            .as_ref()
            .is_some_and(CdkDropListGroup::is_disabled)
        {
            return false;
        }
        if cfg
            .enter_predicate
            .as_ref()
            .is_some_and(|pred| !pred(payload, target_index))
        {
            return false;
        }
        match source_list_id {
            None => true,
            Some(src) if src == target_list_id => !cfg.sorting_disabled,
            Some(src) => {
                cfg.connected_to.contains(src)
                    || cfg
                        .group
                        .as_ref()
                        .is_some_and(|g| g.can_transfer(src, target_list_id))
                    || self
                        .lists
                        .get(src)
                        .is_some_and(|s| s.cfg.connected_to.contains(target_list_id))
            }
        }
    }

    /// Begins tracking a pointer drag session.
    fn begin_drag<T: Clone + 'static>(&mut self, spec: DragStartSpec<T>) {
        let start_bounds = self.drag_bounds.get(&spec.drag_id).copied();
        self.active = Some(ActiveDragSession {
            drag_id: spec.drag_id,
            source_list_id: spec.source_list_id,
            source_index: spec.source_index,
            axis: spec.axis,
            start_pointer: spec.start_pointer,
            current_pointer: spec.start_pointer,
            delta: point(px(0.), px(0.)),
            start_bounds,
            boundary_bounds: spec.boundary_bounds,
            threshold_px: spec.threshold_px.max(0.0),
            started: spec.threshold_px <= 0.0,
            hover_list_id: None,
            hover_index: None,
            payload_type: TypeId::of::<T>(),
            payload: Rc::new(spec.data),
            callbacks: spec.callbacks,
        });
    }

    fn compute_constrained_delta(
        session: &ActiveDragSession,
        pointer: Point<Pixels>,
    ) -> Point<Pixels> {
        let raw_delta = session
            .axis
            .constrain_delta(pointer - session.start_pointer);
        if let (Some(start_bounds), Some(boundary)) =
            (session.start_bounds, session.boundary_bounds)
        {
            let clamped_origin = DragAxis::clamp_origin_to_bounds(
                start_bounds.origin + raw_delta,
                boundary,
                start_bounds.size,
            );
            session
                .axis
                .constrain_delta(clamped_origin - start_bounds.origin)
        } else {
            raw_delta
        }
    }

    fn insertion_index(record: &DropListRecord, pointer: Point<Pixels>) -> usize {
        if record.item_bounds.is_empty() {
            return 0;
        }
        let horizontal = record.cfg.orientation == DragAxis::Horizontal;
        for (ix, item_rect) in record.item_bounds.iter().enumerate() {
            let center = item_rect.center();
            let before = if horizontal {
                pointer.x < center.x
            } else {
                pointer.y < center.y
            };
            if before {
                return ix;
            }
        }
        record.item_bounds.len()
    }

    fn resolve_hover_target(
        &self,
        session: &ActiveDragSession,
        pointer: Point<Pixels>,
    ) -> Option<(ElementId, usize)> {
        let mut candidates: Vec<_> = self
            .lists
            .iter()
            .filter(|(_, r)| r.bounds.contains(&pointer))
            .collect();
        candidates.sort_by(|(a_id, _), (b_id, _)| format!("{a_id:?}").cmp(&format!("{b_id:?}")));
        for (list_id, record) in candidates {
            let mut ix = Self::insertion_index(record, pointer);
            if session.source_list_id.as_ref() == Some(list_id) && !record.item_bounds.is_empty() {
                ix = ix.min(record.item_bounds.len() - 1);
            }
            if self.can_accept_from(
                session.source_list_id.as_ref(),
                list_id,
                session.payload_type,
                session.payload.as_ref(),
                ix,
            ) {
                return Some((list_id.clone(), ix));
            }
        }
        None
    }

    /// Updates pointer coordinates during an active window-captured drag.
    pub fn update_pointer(
        &mut self,
        pointer: Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Some(mut session) = self.active.take() else {
            return false;
        };
        session.current_pointer = pointer;
        let dist = f32::from(pointer.x - session.start_pointer.x)
            .hypot(f32::from(pointer.y - session.start_pointer.y));
        let just_started = !session.started && dist >= session.threshold_px;
        if just_started {
            session.started = true;
        }
        session.delta = Self::compute_constrained_delta(&session, pointer);

        let next_hover = session
            .started
            .then(|| self.resolve_hover_target(&session, pointer))
            .flatten();
        let prev_hover_id = session.hover_list_id.clone();
        let next_hover_id = next_hover.as_ref().map(|(id, _)| id.clone());
        let next_hover_ix = next_hover.as_ref().map(|(_, ix)| *ix);
        session.hover_list_id = next_hover_id.clone();
        session.hover_index = next_hover_ix;

        let started_cb = just_started
            .then(|| session.callbacks.started.clone())
            .flatten();
        let moved_cb = session
            .started
            .then(|| session.callbacks.moved.clone())
            .flatten();
        let (delta, source_index) = (session.delta, session.source_index);
        self.active = Some(session);

        if let Some(cb) = started_cb {
            cb(window, cx);
        }
        if prev_hover_id != next_hover_id {
            if let Some(prev_id) = prev_hover_id
                && let Some(cb) = self
                    .lists
                    .get(&prev_id)
                    .and_then(|r| r.cfg.on_exited.clone())
            {
                cb(&prev_id, source_index, window, cx);
            }
            if let Some(next_id) = next_hover_id
                && let Some(cb) = self
                    .lists
                    .get(&next_id)
                    .and_then(|r| r.cfg.on_entered.clone())
            {
                cb(&next_id, next_hover_ix.unwrap_or(0), window, cx);
            }
        }
        if let Some(cb) = moved_cb {
            cb(pointer, delta, window, cx);
        }
        true
    }

    /// Completes the active drag on pointer release anywhere in the window.
    pub fn finish_drag(&mut self, window: &mut Window, cx: &mut App) -> bool {
        let Some(session) = self.active.take() else {
            return false;
        };
        if !session.started {
            return false;
        }
        let pointer = session.current_pointer;
        let target = self.resolve_hover_target(&session, pointer);
        let dropped = target.is_some();
        if let Some((target_id, target_ix)) = target
            && let Some(rec) = self.lists.get(&target_id)
            && let Some(dispatcher) = rec.cfg.on_drop_dispatch.clone()
        {
            let over = rec.bounds.contains(&pointer);
            dispatcher(
                DropContext {
                    payload: session.payload,
                    previous_index: session.source_index,
                    current_index: target_ix,
                    previous_container: session.source_list_id,
                    distance: session.delta,
                    over,
                },
                window,
                cx,
            );
        }
        if let Some(ended) = session.callbacks.ended {
            ended(dropped, session.delta, window, cx);
        }
        true
    }

    /// Cancels an active drag (for instance via `Escape`) without firing a drop.
    pub fn cancel_drag(&mut self, window: &mut Window, cx: &mut App) -> bool {
        let Some(session) = self.active.take() else {
            return false;
        };
        if session.started
            && let Some(ended) = session.callbacks.ended
        {
            ended(false, point(px(0.), px(0.)), window, cx);
        }
        true
    }
}

type DragStartHandler<T> = Rc<dyn Fn(&T, &mut Window, &mut App)>;
type DragMoveHandler<T> = Rc<dyn Fn(CdkDragMove<T>, &mut Window, &mut App)>;
type DragEndHandler<T> = Rc<dyn Fn(&T, bool, Point<Pixels>, &mut Window, &mut App)>;

/// Headless draggable wrapper providing window-wide pointer capture, axis lock, and boundary clamp.
#[derive(IntoElement)]
pub struct CdkDrag<T: Clone + 'static> {
    id: ElementId,
    data: T,
    state: Option<Entity<DragDropState>>,
    drop_list_id: Option<ElementId>,
    index: usize,
    axis: DragAxis,
    disabled: bool,
    threshold_px: f32,
    boundary_bounds: Option<Bounds<Pixels>>,
    focus_handle: Option<FocusHandle>,
    on_started: Option<DragStartHandler<T>>,
    on_moved: Option<DragMoveHandler<T>>,
    on_ended: Option<DragEndHandler<T>>,
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl<T: Clone + 'static> std::fmt::Debug for CdkDrag<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdkDrag")
            .field("id", &self.id)
            .field("axis", &self.axis)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

impl<T: Clone + 'static> CdkDrag<T> {
    /// Creates a headless draggable item wrapping `data`.
    pub fn new(id: impl Into<ElementId>, data: T) -> Self {
        Self {
            id: id.into(),
            data,
            state: None,
            drop_list_id: None,
            index: 0,
            axis: DragAxis::Free,
            disabled: false,
            threshold_px: DEFAULT_DRAG_THRESHOLD_PX,
            boundary_bounds: None,
            focus_handle: None,
            on_started: None,
            on_moved: None,
            on_ended: None,
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }

    builder_setters! {
        /// Shares an explicit [`DragDropState`] entity across drags and drop lists.
        opt state: Entity<DragDropState>;
        /// Locks drag translation to [`DragAxis`].
        axis: DragAxis;
        /// Disables dragging on this item.
        disabled: bool;
        /// Constrains drag translation so the item stays inside `bounds`.
        opt boundary_bounds: Bounds<Pixels>;
        /// Binds an optional focus handle (registered after `.test_support()`).
        opt_ref_clone track_focus -> focus_handle: FocusHandle;
        /// Callback fired when pointer travel exceeds [`Self::start_threshold`].
        opt_rc on_started: (&T, &mut Window, &mut App);
        /// Callback fired on every window-captured pointer move while dragging.
        opt_rc on_moved: (CdkDragMove<T>, &mut Window, &mut App);
        /// Callback fired when the drag ends (`dropped` indicates acceptance).
        opt_rc on_ended: (&T, bool, Point<Pixels>, &mut Window, &mut App);
    }

    /// Associates this item with an owning [`CdkDropList`] ID and index.
    pub fn in_drop_list(mut self, list_id: impl Into<ElementId>, index: usize) -> Self {
        self.drop_list_id = Some(list_id.into());
        self.index = index;
        self
    }

    /// Sets the pointer travel threshold in pixels before drag activation.
    pub fn start_threshold(mut self, threshold_px: f32) -> Self {
        self.threshold_px = threshold_px.max(0.0);
        self
    }
}

impl<T: Clone + 'static> Styled for CdkDrag<T> {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl<T: Clone + 'static> ParentElement for CdkDrag<T> {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

fn with_drag_state_mut<R>(
    state: Option<&Entity<DragDropState>>,
    cx: &mut App,
    f: impl FnOnce(&mut DragDropState, &mut App) -> R,
) -> R {
    if let Some(entity) = state {
        entity.update(cx, |s, cx| f(s, cx))
    } else {
        DragDropState::ensure(cx);
        let mut removed = cx.remove_global::<DragDropState>();
        let out = f(&mut removed, cx);
        cx.set_global(removed);
        out
    }
}

fn erase_drag_callbacks<T: Clone + 'static>(
    data: &T,
    list_id: &Option<ElementId>,
    index: usize,
    on_started: Option<DragStartHandler<T>>,
    on_moved: Option<DragMoveHandler<T>>,
    on_ended: Option<DragEndHandler<T>>,
) -> ErasedDragCallbacks {
    let started = on_started.map(|cb| {
        let item = data.clone();
        Rc::new(move |w: &mut Window, cx: &mut App| cb(&item, w, cx)) as DragStartedAnyCallback
    });
    let moved = on_moved.map(|cb| {
        let (item, list) = (data.clone(), list_id.clone());
        Rc::new(
            move |pointer_position, distance, w: &mut Window, cx: &mut App| {
                let ev = CdkDragMove {
                    item: item.clone(),
                    source_index: index,
                    source_container: list.clone(),
                    pointer_position,
                    distance,
                };
                cb(ev, w, cx);
            },
        ) as DragMovedAnyCallback
    });
    let ended = on_ended.map(|cb| {
        let item = data.clone();
        Rc::new(move |dropped, distance, w: &mut Window, cx: &mut App| {
            cb(&item, dropped, distance, w, cx)
        }) as DragEndedCallback
    });
    ErasedDragCallbacks {
        started,
        moved,
        ended,
    }
}

fn build_drag_capture(
    drag_id: ElementId,
    state: Option<Entity<DragDropState>>,
) -> WindowDragCapture {
    let (id_move, id_up) = (drag_id.clone(), drag_id);
    let (state_move, state_up) = (state.clone(), state);
    WindowDragCapture::new(
        move |ev: &MouseMoveEvent, window, cx| {
            let changed = with_drag_state_mut(state_move.as_ref(), cx, |s, cx| {
                if s.active_drag_id() != Some(&id_move) {
                    return false;
                }
                if ev.dragging() {
                    s.update_pointer(ev.position, window, cx)
                } else {
                    s.finish_drag(window, cx)
                }
            });
            if changed {
                window.refresh();
                cx.stop_propagation();
            }
        },
        move |ev: &MouseUpEvent, window, cx| {
            if ev.button == MouseButton::Left
                && with_drag_state_mut(state_up.as_ref(), cx, |s, cx| {
                    s.active_drag_id() == Some(&id_up) && s.finish_drag(window, cx)
                })
            {
                window.refresh();
                cx.stop_propagation();
            }
        },
    )
}

impl<T: Clone + 'static> RenderOnce for CdkDrag<T> {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        DragDropState::ensure(cx);
        let state_opt = self.state.clone();
        let (id_prepaint, id_down, id_cap) = (self.id.clone(), self.id.clone(), self.id.clone());
        let (state_prepaint, state_down, state_key, state_cap) = (
            state_opt.clone(),
            state_opt.clone(),
            state_opt.clone(),
            state_opt,
        );
        let callbacks = erase_drag_callbacks(
            &self.data,
            &self.drop_list_id,
            self.index,
            self.on_started,
            self.on_moved,
            self.on_ended,
        );
        let (data, list_id, index, axis, boundary, threshold_px) = (
            self.data,
            self.drop_list_id,
            self.index,
            self.axis,
            self.boundary_bounds,
            self.threshold_px,
        );

        div()
            .id(self.id)
            .test_support()
            .when_some(self.focus_handle, |el, handle| el.track_focus(&handle))
            .on_prepaint(move |bounds, _, cx| {
                with_drag_state_mut(state_prepaint.as_ref(), cx, |s, _| {
                    s.set_drag_bounds(id_prepaint.clone(), bounds);
                });
            })
            .when(!self.disabled, |el| {
                el.on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    let cbs = callbacks.clone();
                    with_drag_state_mut(state_down.as_ref(), cx, |s, _| {
                        s.begin_drag(DragStartSpec {
                            drag_id: id_down.clone(),
                            data: data.clone(),
                            source_list_id: list_id.clone(),
                            source_index: index,
                            axis,
                            start_pointer: ev.position,
                            boundary_bounds: boundary,
                            threshold_px,
                            callbacks: cbs,
                        });
                    });
                    window.refresh();
                    cx.stop_propagation();
                })
                .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                    if ev.keystroke.key == "escape"
                        && with_drag_state_mut(state_key.as_ref(), cx, |s, cx| {
                            s.cancel_drag(window, cx)
                        })
                    {
                        window.prevent_default();
                        cx.stop_propagation();
                        window.refresh();
                    }
                })
                .child(build_drag_capture(id_cap, state_cap))
            })
            .refine_style(&self.style)
            .children(self.children)
    }
}

type DropHandler<T> = Rc<dyn Fn(CdkDragDrop<T>, &mut Window, &mut App)>;
type EnterPredicate<T> = Rc<dyn Fn(&T, usize) -> bool>;

/// Headless drop container tracking item bounds, connected lists, groups, and drop dispatch.
#[derive(IntoElement)]
pub struct CdkDropList<T: Clone + 'static> {
    id: ElementId,
    state: Option<Entity<DragDropState>>,
    orientation: DragAxis,
    disabled: bool,
    sorting_disabled: bool,
    connected_to: Vec<ElementId>,
    group: Option<CdkDropListGroup>,
    enter_predicate: Option<EnterPredicate<T>>,
    on_dropped: Option<DropHandler<T>>,
    on_entered: Option<ListHoverCallback>,
    on_exited: Option<ListHoverCallback>,
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl<T: Clone + 'static> std::fmt::Debug for CdkDropList<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdkDropList")
            .field("id", &self.id)
            .field("orientation", &self.orientation)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

impl<T: Clone + 'static> CdkDropList<T> {
    /// Creates a headless drop-list container identified by `id`.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            state: None,
            orientation: DragAxis::Vertical,
            disabled: false,
            sorting_disabled: false,
            connected_to: Vec::new(),
            group: None,
            enter_predicate: None,
            on_dropped: None,
            on_entered: None,
            on_exited: None,
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }

    builder_setters! {
        /// Shares an explicit [`DragDropState`] entity with draggable items and sibling lists.
        opt state: Entity<DragDropState>;
        /// Configures item ordering axis (`Vertical` or `Horizontal`) for drop-index hit testing.
        orientation: DragAxis;
        /// Disables accepting drops into this list.
        disabled: bool;
        /// Disables reordering items within this same drop list.
        sorting_disabled: bool;
        /// Connects this drop list to sibling drop-list IDs so items can transfer across them.
        into_vec connected_to: ElementId;
        /// Predicate controlling whether `item` may enter at `target_index`.
        opt_rc enter_predicate: (&T, usize) -> bool;
        /// Handler invoked when a compatible dragged item is released over this list.
        opt_rc on_dropped: (CdkDragDrop<T>, &mut Window, &mut App);
        /// Handler invoked when a compatible dragged item enters this list.
        opt_rc on_entered: (&ElementId, usize, &mut Window, &mut App);
        /// Handler invoked when a dragged item leaves this list.
        opt_rc on_exited: (&ElementId, usize, &mut Window, &mut App);
    }

    /// Joins a shared [`CdkDropListGroup`].
    pub fn group(mut self, group: CdkDropListGroup) -> Self {
        group.register(self.id.clone());
        self.group = Some(group);
        self
    }
}

impl<T: Clone + 'static> Styled for CdkDropList<T> {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl<T: Clone + 'static> ParentElement for CdkDropList<T> {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

fn erase_drop_handler<T: Clone + 'static>(
    target_id: ElementId,
    handler: DropHandler<T>,
) -> AnyDropDispatcher {
    Rc::new(move |ctx: DropContext, window: &mut Window, cx: &mut App| {
        if let Some(item) = ctx.payload.downcast_ref::<T>() {
            let ev = CdkDragDrop {
                item: item.clone(),
                previous_index: ctx.previous_index,
                current_index: ctx.current_index,
                previous_container: ctx.previous_container,
                container: target_id.clone(),
                is_pointer_over_container: ctx.over,
                distance: ctx.distance,
            };
            handler(ev, window, cx);
        }
    })
}

impl<T: Clone + 'static> RenderOnce for CdkDropList<T> {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let item_bounds_slot = Rc::new(RefCell::new(vec![Bounds::default(); self.children.len()]));
        let wrapped_children = self
            .children
            .into_iter()
            .enumerate()
            .map(|(ix, child)| {
                let slot = Rc::clone(&item_bounds_slot);
                div()
                    .on_prepaint(move |bounds, _, _| {
                        let mut guard = slot.borrow_mut();
                        if ix < guard.len() {
                            guard[ix] = bounds;
                        }
                    })
                    .child(child)
                    .into_any_element()
            })
            .collect::<Vec<_>>();

        let (list_id, list_id_prepaint) = (self.id.clone(), self.id.clone());
        let (state_opt, state_prepaint) = (self.state.clone(), self.state);
        let enter_predicate = self.enter_predicate.map(|pred| {
            Rc::new(move |any: &dyn Any, ix: usize| {
                any.downcast_ref::<T>().is_some_and(|item| pred(item, ix))
            }) as AnyEnterPredicate
        });
        let on_drop_dispatch = self
            .on_dropped
            .map(|h| erase_drop_handler(list_id.clone(), h));

        with_drag_state_mut(state_opt.as_ref(), cx, |s, _| {
            s.upsert_drop_list(DropListConfig {
                list_id,
                orientation: self.orientation,
                disabled: self.disabled,
                sorting_disabled: self.sorting_disabled,
                connected_to: self.connected_to,
                group: self.group,
                payload_type: TypeId::of::<T>(),
                enter_predicate,
                on_drop_dispatch,
                on_entered: self.on_entered,
                on_exited: self.on_exited,
            });
        });

        div()
            .id(self.id)
            .test_support()
            .on_prepaint(move |bounds, _, cx| {
                let items = item_bounds_slot.borrow().clone();
                with_drag_state_mut(state_prepaint.as_ref(), cx, |s, _| {
                    s.update_drop_list_bounds(&list_id_prepaint, bounds, items);
                });
            })
            .refine_style(&self.style)
            .children(wrapped_children)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, size};

    #[test]
    fn array_helpers_move_transfer_and_copy_safely() {
        let mut items = vec!["a", "b", "c", "d"];
        move_item_in_array(&mut items, 0, 2);
        assert_eq!(items, vec!["b", "c", "a", "d"]);
        move_item_in_array(&mut items, 3, 1);
        assert_eq!(items, vec!["b", "d", "c", "a"]);
        move_item_in_array(&mut items, 99, 0);
        assert_eq!(items, vec!["a", "b", "d", "c"]);

        let mut other = vec!["x", "y"];
        transfer_array_item(&mut items, &mut other, 1, 1);
        assert_eq!(items, vec!["a", "d", "c"]);
        assert_eq!(other, vec!["x", "b", "y"]);

        copy_array_item(&items, &mut other, 2, 10);
        assert_eq!(items, vec!["a", "d", "c"]);
        assert_eq!(other, vec!["x", "b", "y", "c"]);
    }

    #[test]
    fn axis_and_boundary_clamp_constrain_deltas() {
        assert_eq!(
            DragAxis::Horizontal.constrain_delta(point(px(25.), px(-40.))),
            point(px(25.), px(0.))
        );
        assert_eq!(
            DragAxis::Vertical.constrain_delta(point(px(25.), px(-40.))),
            point(px(0.), px(-40.))
        );

        let container = Bounds::new(point(px(10.), px(20.)), size(px(100.), px(80.)));
        let clamped = DragAxis::clamp_origin_to_bounds(
            point(px(200.), px(-5.)),
            container,
            size(px(20.), px(10.)),
        );
        assert_eq!(clamped, point(px(90.), px(20.)));
    }

    #[gpui_kit::test]
    fn window_drag_capture_continues_outside_hitbox_and_transfers_between_lists(
        cx: &mut TestAppContext,
    ) {
        struct DragHarness {
            drag_state: Entity<DragDropState>,
            group: CdkDropListGroup,
            left_items: Rc<RefCell<Vec<&'static str>>>,
            right_items: Rc<RefCell<Vec<&'static str>>>,
            last_delta: Rc<RefCell<Point<Pixels>>>,
        }

        impl Render for DragHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let left = self.left_items.borrow().clone();
                let right = self.right_items.borrow().clone();
                let left_ref_a = Rc::clone(&self.left_items);
                let right_ref_a = Rc::clone(&self.right_items);
                let left_ref_b = Rc::clone(&self.left_items);
                let right_ref_b = Rc::clone(&self.right_items);
                let delta_sink = Rc::clone(&self.last_delta);
                let view_id = cx.entity().entity_id();

                div()
                    .size_full()
                    .flex()
                    .flex_row()
                    .gap(px(20.))
                    .child(
                        CdkDropList::<&'static str>::new("list-left")
                            .state(self.drag_state.clone())
                            .group(self.group.clone())
                            .w(px(140.))
                            .h(px(200.))
                            .on_dropped(move |drop, _, cx| {
                                if drop.previous_container == Some(ElementId::from("list-right")) {
                                    let mut r = right_ref_a.borrow_mut();
                                    let mut l = left_ref_a.borrow_mut();
                                    transfer_array_item(
                                        &mut r,
                                        &mut l,
                                        drop.previous_index,
                                        drop.current_index,
                                    );
                                } else {
                                    let mut l = left_ref_a.borrow_mut();
                                    move_item_in_array(
                                        &mut l,
                                        drop.previous_index,
                                        drop.current_index,
                                    );
                                }
                                cx.notify(view_id);
                            })
                            .children(left.into_iter().enumerate().map(|(ix, label)| {
                                let delta_sink = Rc::clone(&delta_sink);
                                CdkDrag::new(("drag-left", ix), label)
                                    .state(self.drag_state.clone())
                                    .in_drop_list("list-left", ix)
                                    .h(px(40.))
                                    .w_full()
                                    .on_moved(move |ev, _, _| {
                                        *delta_sink.borrow_mut() = ev.distance;
                                    })
                                    .child(label)
                                    .into_any_element()
                            })),
                    )
                    .child(
                        CdkDropList::<&'static str>::new("list-right")
                            .state(self.drag_state.clone())
                            .group(self.group.clone())
                            .w(px(140.))
                            .h(px(200.))
                            .on_dropped(move |drop, _, cx| {
                                if drop.previous_container == Some(ElementId::from("list-left")) {
                                    let mut l = left_ref_b.borrow_mut();
                                    let mut r = right_ref_b.borrow_mut();
                                    transfer_array_item(
                                        &mut l,
                                        &mut r,
                                        drop.previous_index,
                                        drop.current_index,
                                    );
                                }
                                cx.notify(view_id);
                            })
                            .children(right.into_iter().enumerate().map(|(ix, label)| {
                                CdkDrag::new(("drag-right", ix), label)
                                    .state(self.drag_state.clone())
                                    .in_drop_list("list-right", ix)
                                    .h(px(40.))
                                    .w_full()
                                    .child(label)
                                    .into_any_element()
                            })),
                    )
            }
        }

        cx.update(gpui_kit::init);
        let left_items = Rc::new(RefCell::new(vec!["First", "Second"]));
        let right_items = Rc::new(RefCell::new(vec!["Third"]));
        let last_delta = Rc::new(RefCell::new(point(px(0.), px(0.))));
        let (window, entity) =
            crate::test_support::open_test_window(cx, Some(size(px(360.), px(240.))), |_, cx| {
                let drag_state = cx.new(|_| DragDropState::new());
                let group = CdkDropListGroup::new("kanban");
                cx.new(|_| DragHarness {
                    drag_state,
                    group,
                    left_items: Rc::clone(&left_items),
                    right_items: Rc::clone(&right_items),
                    last_delta: Rc::clone(&last_delta),
                })
            });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let drag_bounds = window.find(("drag-left", 0_usize)).bounds();
            let right_bounds = window.find("list-right").bounds();
            // Drag from first left item across empty space completely outside its hitbox into right list.
            window.drag(drag_bounds.center(), right_bounds.center(), cx);
            window.render_frame(cx);
            assert!(!entity.read(cx).drag_state.read(cx).is_dragging());
            assert_eq!(*left_items.borrow(), vec!["Second"]);
            assert_eq!(*right_items.borrow(), vec!["Third", "First"]);
            assert!(last_delta.borrow().x > px(50.));

            // Dragging completely outside all drop lists still tracks moves and cleanly releases on MouseUp.
            let left_second = window.find(("drag-left", 0_usize)).bounds().center();
            window.drag(left_second, point(px(350.), px(230.)), cx);
            window.render_frame(cx);
            assert!(!entity.read(cx).drag_state.read(cx).is_dragging());
            assert_eq!(*left_items.borrow(), vec!["Second"]);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn free_drag_with_axis_and_boundary_clamp_respects_escape_cancel(cx: &mut TestAppContext) {
        struct FreeDragHarness {
            drag_state: Entity<DragDropState>,
            focus: FocusHandle,
            ended_dropped: Rc<RefCell<Vec<bool>>>,
            last_delta: Rc<RefCell<Point<Pixels>>>,
        }

        impl Render for FreeDragHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let ended = Rc::clone(&self.ended_dropped);
                let delta_sink = Rc::clone(&self.last_delta);
                let delta_end = Rc::clone(&self.last_delta);
                let boundary = Bounds::new(point(px(0.), px(0.)), size(px(120.), px(100.)));
                div().size_full().child(
                    CdkDrag::new("free-box", 42usize)
                        .state(self.drag_state.clone())
                        .track_focus(&self.focus)
                        .axis(DragAxis::Horizontal)
                        .boundary_bounds(boundary)
                        .w(px(40.))
                        .h(px(40.))
                        .on_moved(move |ev, _, _| {
                            *delta_sink.borrow_mut() = ev.distance;
                        })
                        .on_ended(move |_, dropped, delta, _, _| {
                            ended.borrow_mut().push(dropped);
                            *delta_end.borrow_mut() = delta;
                        })
                        .child("Box"),
                )
            }
        }

        cx.update(gpui_kit::init);
        let ended_dropped = Rc::new(RefCell::new(Vec::new()));
        let last_delta = Rc::new(RefCell::new(point(px(0.), px(0.))));
        let (window, entity) =
            crate::test_support::open_test_window(cx, Some(size(px(300.), px(200.))), |_, cx| {
                let drag_state = cx.new(|_| DragDropState::new());
                let focus = cx.focus_handle();
                cx.new(|_| FreeDragHarness {
                    drag_state,
                    focus,
                    ended_dropped: Rc::clone(&ended_dropped),
                    last_delta: Rc::clone(&last_delta),
                })
            });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let box_bounds = window.find("free-box").bounds();
            let focus = entity.read(cx).focus.clone();
            focus.focus(window, cx);
            window.render_frame(cx);

            // Drag past the 120px right boundary (40px box => max delta.x = 80px) and vertically (ignored).
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
                    button: MouseButton::Left,
                    position: box_bounds.center(),
                    modifiers: Default::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseMove(MouseMoveEvent {
                    position: box_bounds.center() + point(px(200.), px(90.)),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Default::default(),
                }),
                cx,
            );
            window.render_frame(cx);
            assert!(entity.read(cx).drag_state.read(cx).is_dragging());
            assert_eq!(*last_delta.borrow(), point(px(80.), px(0.)));

            window.press("escape", cx);
            window.render_frame(cx);
            assert!(!entity.read(cx).drag_state.read(cx).is_dragging());
            assert_eq!(*ended_dropped.borrow(), vec![false]);
            assert_eq!(*last_delta.borrow(), point(px(0.), px(0.)));
        })
        .unwrap();
    }
}
