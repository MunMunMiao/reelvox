//! Headless accessibility primitives: focus trapping, focus origin monitoring, keyboard list
//! managers, live-region announcements, high-contrast detection, and interactivity checks.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

#[cfg(any(test, feature = "test-support"))]
use gpui_kit::base::test_support::ElementSnapshot;
use gpui_kit::base::{ObservedElement, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Bounds, Div, Element, ElementId, FocusHandle, Global, GlobalElementId, InspectorElementId,
    Keystroke, LayoutId, Modifiers, Orientation, Pixels, Role, SharedString, Stateful,
    Subscription, Task, WeakFocusHandle, Window, WindowAppearance, WindowId, accesskit, div, px,
};

use super::bidi::{Direction, Directionality};
use crate::interaction::{TypeaheadBuffer, TypeaheadOutcome, is_editable_context};

/// RAII registration handle for an active [`FocusTrap`] on [`FocusTrapStack`].
pub struct FocusTrapToken(#[expect(dead_code, reason = "RAII Rc lifetime token")] Rc<()>);
rv_core::impl_debug_non_exhaustive!(opaque FocusTrapToken);

#[derive(Debug)]
struct FocusTrapEntry {
    focus: FocusHandle,
    alive: Weak<()>,
    paused: bool,
}

/// Window-ordered stack of active [`FocusTrap`]s supporting automatic pause/resume.
#[derive(Debug, Default)]
pub struct FocusTrapStack {
    windows: HashMap<WindowId, Vec<FocusTrapEntry>>,
}
impl Global for FocusTrapStack {}

impl FocusTrapStack {
    fn sync_window(entries: &mut Vec<FocusTrapEntry>) {
        entries.retain(|e| e.alive.strong_count() > 0);
        if let Some((last, rest)) = entries.split_last_mut() {
            last.paused = false;
            rest.iter_mut().for_each(|e| e.paused = true);
        }
    }
    fn entries<'a>(window: &Window, cx: &'a App) -> Option<&'a [FocusTrapEntry]> {
        cx.try_global::<Self>()?
            .windows
            .get(&window.window_handle().window_id())
            .map(Vec::as_slice)
    }
    /// Pushes `trap` onto the active stack for `window`, pausing lower traps until dropped.
    pub fn push(window: &Window, trap: &FocusTrap, cx: &mut App) -> FocusTrapToken {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
        }
        let token = Rc::new(());
        let id = window.window_handle().window_id();
        let entries = cx.global_mut::<Self>().windows.entry(id).or_default();
        entries.retain(|e| e.alive.strong_count() > 0 && e.focus != trap.root);
        entries.push(FocusTrapEntry {
            focus: trap.root.clone(),
            alive: Rc::downgrade(&token),
            paused: false,
        });
        Self::sync_window(entries);
        FocusTrapToken(token)
    }
    fn prune_empty(window: &Window, cx: &mut App, f: impl FnOnce(&mut Vec<FocusTrapEntry>)) {
        if !cx.has_global::<Self>() {
            return;
        }
        let id = window.window_handle().window_id();
        let stack = cx.global_mut::<Self>();
        if let Some(entries) = stack.windows.get_mut(&id) {
            f(entries);
            if entries.is_empty() {
                stack.windows.remove(&id);
            }
        }
    }
    /// Explicitly removes `trap` from the active stack for `window` and unpauses the top trap.
    pub fn pop(window: &Window, trap: &FocusTrap, cx: &mut App) {
        Self::prune_empty(window, cx, |entries| {
            entries.retain(|e| e.focus != trap.root && e.alive.strong_count() > 0);
            Self::sync_window(entries);
        });
    }
    /// Explicitly marks `trap` paused or resumed in `window`.
    pub fn set_paused(window: &Window, trap: &FocusTrap, paused: bool, cx: &mut App) {
        Self::prune_empty(window, cx, |entries| {
            entries.retain(|e| e.alive.strong_count() > 0);
            if let Some(entry) = entries.iter_mut().find(|e| e.focus == trap.root) {
                entry.paused = paused;
            }
        });
    }
    /// Returns `true` when `trap` is currently registered and paused by a nested trap.
    pub fn is_paused(window: &Window, trap: &FocusTrap, cx: &App) -> bool {
        let Some(entries) = Self::entries(window, cx) else {
            return false;
        };
        let (n, tp, other) = entries.iter().filter(|e| e.alive.strong_count() > 0).fold(
            (0usize, false, false),
            |(n, tp, _), e| {
                let s = e.focus == trap.root;
                (n + 1, if s { e.paused } else { tp }, !s)
            },
        );
        n > 1 && (tp || other)
    }
    /// Number of currently live registered traps in `window`.
    pub fn active_depth(window: &Window, cx: &App) -> usize {
        Self::entries(window, cx).map_or(0, |es| {
            es.iter().filter(|e| e.alive.strong_count() > 0).count()
        })
    }
}

/// Headless focus trap root scoping keyboard Tab traversal and guarded focus restoration.
#[derive(Clone)]
pub struct FocusTrap {
    pub root: FocusHandle,
}
rv_core::impl_debug_non_exhaustive!(FocusTrap);

impl FocusTrap {
    pub fn new(cx: &App) -> Self {
        Self {
            root: cx.focus_handle(),
        }
    }
    pub fn with_root(root: FocusHandle) -> Self {
        Self { root }
    }
    pub fn push_active(&self, window: &Window, cx: &mut App) -> FocusTrapToken {
        FocusTrapStack::push(window, self, cx)
    }
    pub fn is_paused(&self, window: &Window, cx: &App) -> bool {
        FocusTrapStack::is_paused(window, self, cx)
    }
    /// Makes `element` the trap root. Caller has already invoked `.test_support()`.
    pub fn track(&self, element: ObservedElement<Stateful<Div>>) -> ObservedElement<Stateful<Div>> {
        element
            .track_focus(&self.root)
            .tab_group()
            .key_context("FocusTrap")
    }
    pub fn focus_first_tabbable(&self, window: &mut Window, cx: &mut App) {
        self.focus_tabbable_edge(false, window, cx);
    }
    pub fn focus_last_tabbable(&self, window: &mut Window, cx: &mut App) {
        self.focus_tabbable_edge(true, window, cx);
    }
    /// Focuses `initial_focus` when supplied and inside `self.root`, else the first tabbable child.
    pub fn focus_initial_or_first(
        &self,
        initial_focus: Option<&FocusHandle>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(init) = initial_focus.filter(|h| h.is_rendered(window)) {
            init.focus(window, cx);
            if self.root.contains_focused(window, cx) {
                return;
            }
        }
        self.focus_first_tabbable(window, cx);
    }
    fn cycle_until(
        &self,
        reverse: bool,
        w: &mut Window,
        cx: &mut App,
        mut accept: impl FnMut(&FocusHandle, &Window, &App) -> bool,
    ) -> bool {
        let step = if reverse {
            Window::focus_prev
        } else {
            Window::focus_next
        };
        let mut visited = vec![w.focused(cx)];
        loop {
            step(w, cx);
            let cur = w.focused(cx);
            if let Some(h) = cur.as_ref()
                && accept(h, w, cx)
            {
                return true;
            }
            if visited.contains(&cur) {
                return false;
            }
            visited.push(cur);
        }
    }
    fn focus_tabbable_edge(&self, last: bool, window: &mut Window, cx: &mut App) {
        self.root.focus(window, cx);
        if !self.cycle_until(last, window, cx, |h, w, cx| {
            *h != self.root && h.tab_stop && self.root.contains_focused(w, cx)
        }) {
            self.root.focus(window, cx);
        }
    }
    /// Single-shot guarded restoration: consumes `origin` and restores only if focus is unset or inside `self.root`.
    pub fn restore_focus_once(
        &self,
        origin: &mut Option<WeakFocusHandle>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(origin) = origin.take().and_then(|f| f.upgrade()) else {
            return;
        };
        if window.focused(cx).is_none() || self.root.contains_focused(window, cx) {
            origin.focus(window, cx);
        }
    }
    /// Intercepts `Tab` / `Shift+Tab` inside the active trap and wraps focus within `self.root`.
    pub fn trap_tab(&self, keystroke: &Keystroke, window: &mut Window, cx: &mut App) {
        let m = keystroke.modifiers;
        if self.is_paused(window, cx) || keystroke.key != "tab" || m.control || m.platform || m.alt
        {
            return;
        }
        if !self.cycle_until(m.shift, window, cx, |_, w, cx| {
            self.root.contains_focused(w, cx)
        }) {
            self.root.focus(window, cx);
        }
        cx.stop_propagation();
    }
}

/// Input modality that caused an element to receive focus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FocusOrigin {
    #[default]
    Program,
    Mouse,
    Keyboard,
    Touch,
}

type FocusOriginCallback = Rc<dyn Fn(Option<FocusOrigin>, &mut Window, &mut App)>;

struct MonitoredEntry {
    id: u64,
    handle: WeakFocusHandle,
    origin: Option<FocusOrigin>,
    listener: FocusOriginCallback,
}

#[derive(Default)]
struct FocusMonitorInner {
    next_id: u64,
    entries: Vec<MonitoredEntry>,
    pending: Vec<(WeakFocusHandle, FocusOrigin)>,
}

impl FocusMonitorInner {
    fn insert(
        &mut self,
        handle: &FocusHandle,
        origin: Option<FocusOrigin>,
        listener: FocusOriginCallback,
    ) -> u64 {
        self.entries.retain(|e| e.handle.upgrade().is_some());
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let id = self.next_id;
        self.entries.push(MonitoredEntry {
            id,
            handle: handle.downgrade(),
            origin,
            listener,
        });
        id
    }
    fn take_pending(&mut self, handle: &FocusHandle) -> Option<FocusOrigin> {
        self.pending.retain(|(w, _)| w.upgrade().is_some());
        self.pending
            .iter()
            .position(|(w, _)| w == handle)
            .map(|i| self.pending.remove(i).1)
    }
    fn update(&mut self, id: u64, next: Option<FocusOrigin>) -> bool {
        self.entries
            .iter_mut()
            .find(|e| e.id == id && e.origin != next)
            .is_some_and(|e| {
                e.origin = next;
                true
            })
    }
}

/// Subscription keeping a monitored element registered with [`FocusMonitor`].
pub struct FocusMonitorSubscription {
    id: u64,
    inner: Option<Rc<RefCell<FocusMonitorInner>>>,
    subscriptions: Vec<Subscription>,
}
rv_core::impl_debug_non_exhaustive!(FocusMonitorSubscription, id);

impl FocusMonitorSubscription {
    pub fn detach(mut self) {
        self.inner = None;
        self.subscriptions.drain(..).for_each(Subscription::detach);
    }
}
impl Drop for FocusMonitorSubscription {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.take() {
            inner.borrow_mut().entries.retain(|e| e.id != self.id);
        }
    }
}

/// Tracks whether monitored [`FocusHandle`]s received focus via keyboard, mouse, touch, or program.
#[derive(Clone, Default)]
pub struct FocusMonitor {
    inner: Rc<RefCell<FocusMonitorInner>>,
}
rv_core::impl_debug_non_exhaustive!(opaque FocusMonitor);

impl FocusMonitor {
    pub fn new() -> Self {
        Self::default()
    }
    /// Infers focus origin from the window's latest input modality (or `via_pointer`).
    pub fn detect_origin(window: &Window, via_pointer: bool) -> FocusOrigin {
        if window.last_input_was_keyboard() {
            FocusOrigin::Keyboard
        } else if window.last_input_was_touch() {
            FocusOrigin::Touch
        } else if via_pointer {
            FocusOrigin::Mouse
        } else {
            FocusOrigin::Program
        }
    }
    /// Records an explicit pending origin for the next focus-in transition on `handle`.
    pub fn mark_next_origin(&self, handle: &FocusHandle, origin: FocusOrigin) {
        let mut inner = self.inner.borrow_mut();
        inner
            .pending
            .retain(|(w, _)| w.upgrade().is_some() && w != handle);
        inner.pending.push((handle.downgrade(), origin));
    }
    /// Registers `handle` for focus-in and focus-out modality observation on `window`.
    pub fn monitor(
        &self,
        handle: &FocusHandle,
        window: &mut Window,
        cx: &mut App,
        on_change: impl Fn(Option<FocusOrigin>, &mut Window, &mut App) + 'static,
    ) -> FocusMonitorSubscription {
        let cb: FocusOriginCallback = Rc::new(on_change);
        let init = handle
            .is_focused(window)
            .then(|| Self::detect_origin(window, false));
        let id = self.inner.borrow_mut().insert(handle, init, Rc::clone(&cb));
        let (weak, inner_in, cb_in) = (handle.downgrade(), Rc::clone(&self.inner), Rc::clone(&cb));
        let sub_in = window.on_focus_in(handle, cx, move |w, cx| {
            let Some(live) = weak.upgrade() else { return };
            let origin = {
                let mut inner = inner_in.borrow_mut();
                let o = inner
                    .take_pending(&live)
                    .unwrap_or_else(|| Self::detect_origin(w, false));
                inner.update(id, Some(o)).then_some(o)
            };
            if let Some(o) = origin {
                cb_in(Some(o), w, cx);
            }
        });
        let inner_out = Rc::clone(&self.inner);
        let sub_out = window.on_focus_out(handle, cx, move |_, w, cx| {
            if inner_out.borrow_mut().update(id, None) {
                cb(None, w, cx);
            }
        });
        FocusMonitorSubscription {
            id,
            inner: Some(Rc::clone(&self.inner)),
            subscriptions: vec![sub_in, sub_out],
        }
    }
    /// Synchronizes all monitored entries against current GPUI focus state.
    pub fn sync(&self, window: &mut Window, cx: &mut App) {
        let transitions: Vec<_> = {
            let mut inner = self.inner.borrow_mut();
            inner.entries.retain(|e| e.handle.upgrade().is_some());
            (0..inner.entries.len())
                .filter_map(|i| {
                    let h = inner.entries[i].handle.upgrade()?;
                    let next = h.is_focused(window).then(|| {
                        inner
                            .take_pending(&h)
                            .or(inner.entries[i].origin)
                            .unwrap_or_else(|| Self::detect_origin(window, false))
                    });
                    (inner.entries[i].origin != next).then(|| {
                        inner.entries[i].origin = next;
                        (Rc::clone(&inner.entries[i].listener), next)
                    })
                })
                .collect()
        };
        transitions
            .into_iter()
            .for_each(|(cb, o)| cb(o, window, cx));
    }
    /// Moves focus to `handle` while attributing the transition to `origin`.
    pub fn focus_via(
        &self,
        handle: &FocusHandle,
        origin: FocusOrigin,
        w: &mut Window,
        cx: &mut App,
    ) {
        if !handle.is_focused(w) {
            self.mark_next_origin(handle, origin);
            handle.focus(w, cx);
            return;
        }
        let listeners: Vec<_> = self
            .inner
            .borrow_mut()
            .entries
            .iter_mut()
            .filter(|e| e.handle == *handle && e.origin != Some(origin))
            .map(|e| {
                e.origin = Some(origin);
                Rc::clone(&e.listener)
            })
            .collect();
        listeners.into_iter().for_each(|cb| cb(Some(origin), w, cx));
    }
    pub fn origin_of(&self, handle: &FocusHandle) -> Option<FocusOrigin> {
        self.inner
            .borrow()
            .entries
            .iter()
            .find(|e| e.handle == *handle)?
            .origin
    }
    pub fn is_focused(&self, handle: &FocusHandle) -> bool {
        self.origin_of(handle).is_some()
    }
    pub fn is_keyboard_focused(&self, handle: &FocusHandle) -> bool {
        self.origin_of(handle) == Some(FocusOrigin::Keyboard)
    }
    pub fn stop_monitoring(&self, handle: &FocusHandle) {
        let mut inner = self.inner.borrow_mut();
        inner.entries.retain(|e| e.handle != *handle);
        inner.pending.retain(|(w, _)| w != handle);
    }
}

/// Metadata read by [`ListKeyManager`] for disabled skipping and typeahead matching.
pub trait ListItemMeta {
    fn is_disabled(&self) -> bool {
        false
    }
    fn label(&self) -> Option<&str> {
        None
    }
}

/// Standard item descriptor for [`ListKeyManager`] callers without a custom item type.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListKeyItem {
    pub label: SharedString,
    pub disabled: bool,
}
impl ListKeyItem {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            disabled: false,
        }
    }
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

macro_rules! impl_list_item_meta {
    ($($ty:ty => (|$d:pat_param| $dis:expr, |$s:ident| $lbl:expr));* $(;)?) => {
        $(impl ListItemMeta for $ty {
            fn is_disabled(&self) -> bool { let $d = self; $dis }
            fn label(&self) -> Option<&str> { let $s = self; $lbl }
        })*
    };
}
impl_list_item_meta!(
    ListKeyItem => (|i| i.disabled, |i| Some(i.label.as_ref()));
    &str => (|_| false, |s| Some(*s));
    String => (|_| false, |s| Some(s.as_str()));
    SharedString => (|_| false, |s| Some(s.as_ref()));
    (&str, bool) => (|t| t.1, |t| Some(t.0));
    (String, bool) => (|t| t.1, |t| Some(t.0.as_str()));
    (SharedString, bool) => (|t| t.1, |t| Some(t.0.as_ref()));
    Option<&str> => (|o| o.is_none(), |o| *o);
    Option<SharedString> => (|o| o.is_none(), |o| o.as_deref());
);

/// Outcome of routing a keystroke through [`ListKeyManager`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyManagerOutcome {
    NotHandled,
    Activated(usize),
    Consumed,
}
impl KeyManagerOutcome {
    pub const fn index(&self) -> Option<usize> {
        match *self {
            Self::Activated(ix) => Some(ix),
            Self::NotHandled | Self::Consumed => None,
        }
    }
    pub const fn is_handled(&self) -> bool {
        !matches!(self, Self::NotHandled)
    }
}

/// Headless keyboard manager supporting vertical/horizontal orientation, RTL mirroring, wrapping,
/// `Home`/`End`, disabled-item skipping, and [`TypeaheadBuffer`] character matching.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListKeyManager {
    active_index: Option<usize>,
    orientation: Orientation,
    direction: Direction,
    wrap: bool,
    home_and_end: bool,
    typeahead_enabled: bool,
    page_size: Option<usize>,
    typeahead: TypeaheadBuffer,
}
impl Default for ListKeyManager {
    fn default() -> Self {
        Self::new()
    }
}

macro_rules! forward_with_builders {
    ($(($with:ident, $set:ident $(, $arg:ident : $ty:ty)?)),* $(,)?) => {
        $(pub fn $with(mut self $(, $arg: $ty)?) -> Self { self.$set($($arg)?); self })*
    };
}
macro_rules! list_builders {
    () => {
        forward_with_builders!(
            (with_wrap, set_wrap, wrap: bool),
            (with_vertical_orientation, set_vertical_orientation),
            (with_horizontal_orientation, set_horizontal_orientation, direction: Direction),
            (with_orientation, set_orientation, orientation: Orientation),
            (with_direction, set_direction, direction: Direction),
            (with_home_and_end, set_home_and_end, enabled: bool),
            (with_typeahead, set_typeahead, enabled: bool),
        );
    };
}
macro_rules! list_field_setters {
    ($(($fn:ident, $field:ident : $ty:ty)),* $(,)?) => {
        $(pub fn $fn(&mut self, value: $ty) -> &mut Self { self.$field = value; self })*
    };
}

impl ListKeyManager {
    /// Creates a vertical, non-wrapping [`ListKeyManager`] with `Home`/`End` and typeahead enabled.
    pub fn new() -> Self {
        Self {
            active_index: None,
            orientation: Orientation::Vertical,
            direction: Direction::Ltr,
            wrap: false,
            home_and_end: true,
            typeahead_enabled: true,
            page_size: None,
            typeahead: TypeaheadBuffer::new(),
        }
    }
    list_builders!();
    pub fn with_page_size(mut self, page_size: Option<usize>) -> Self {
        self.page_size = page_size.filter(|&n| n > 0);
        self
    }
    list_field_setters!(
        (set_wrap, wrap: bool),
        (set_orientation, orientation: Orientation),
        (set_direction, direction: Direction),
        (set_home_and_end, home_and_end: bool),
        (set_typeahead, typeahead_enabled: bool),
    );
    pub fn set_vertical_orientation(&mut self) -> &mut Self {
        self.orientation = Orientation::Vertical;
        self
    }
    pub fn set_horizontal_orientation(&mut self, direction: Direction) -> &mut Self {
        self.orientation = Orientation::Horizontal;
        self.direction = direction;
        self
    }
    pub fn active_item_index(&self) -> Option<usize> {
        self.active_index
    }
    pub fn set_active_item(&mut self, index: Option<usize>) {
        self.active_index = index;
    }
    pub fn update_active_item(&mut self, index: Option<usize>) {
        self.active_index = index;
    }
    pub fn reset_typeahead(&mut self) {
        self.typeahead.reset();
    }
    pub fn typeahead_buffer(&self) -> &TypeaheadBuffer {
        &self.typeahead
    }
    fn activate(&mut self, candidate: Option<usize>) -> Option<usize> {
        if candidate.is_some() {
            self.active_index = candidate;
        }
        candidate
    }
    pub fn set_first_item_active<I: ListItemMeta>(&mut self, items: &[I]) -> Option<usize> {
        self.activate(items.iter().position(|i| !i.is_disabled()))
    }
    pub fn set_last_item_active<I: ListItemMeta>(&mut self, items: &[I]) -> Option<usize> {
        self.activate(items.iter().rposition(|i| !i.is_disabled()))
    }
    pub fn set_next_item_active<I: ListItemMeta>(&mut self, items: &[I]) -> Option<usize> {
        self.step(items, 1)
    }
    pub fn set_previous_item_active<I: ListItemMeta>(&mut self, items: &[I]) -> Option<usize> {
        self.step(items, -1)
    }
    fn step<I: ListItemMeta>(&mut self, items: &[I], delta: isize) -> Option<usize> {
        let len = items.len();
        if len == 0 {
            return None;
        }
        let Some(cur) = self.active_index.filter(|&ix| ix < len) else {
            return if delta >= 0 {
                self.set_first_item_active(items)
            } else {
                self.set_last_item_active(items)
            };
        };
        for offset in 1..=len {
            let raw = cur as isize + delta * (offset as isize);
            let ix = if self.wrap {
                raw.rem_euclid(len as isize) as usize
            } else {
                usize::try_from(raw).ok().filter(|&x| x < len)?
            };
            if !items[ix].is_disabled() {
                return self.activate(Some(ix));
            }
        }
        None
    }
    fn step_page<I: ListItemMeta>(
        &mut self,
        items: &[I],
        forward: bool,
        page: usize,
    ) -> Option<usize> {
        let len = items.len();
        if len == 0 {
            return None;
        }
        let cur = self.active_index.filter(|&i| i < len).unwrap_or(0);
        let ok = |ix: &usize| !items[*ix].is_disabled();
        let next = if forward {
            let t = cur.saturating_add(page).min(len - 1);
            (t..len).find(ok).or_else(|| (cur..t).rev().find(ok))
        } else {
            let t = cur.saturating_sub(page);
            (0..=t).rev().find(ok).or_else(|| ((t + 1)..=cur).find(ok))
        };
        self.activate(next)
    }
    pub fn on_keydown_in_window<I: ListItemMeta>(
        &mut self,
        keystroke: &Keystroke,
        items: &[I],
        window: &Window,
        cx: &App,
    ) -> KeyManagerOutcome {
        self.dispatch_keydown(
            !is_editable_context(window),
            keystroke,
            items,
            cx.background_executor().now(),
        )
    }
    pub fn on_keydown<I: ListItemMeta>(
        &mut self,
        keystroke: &Keystroke,
        items: &[I],
        now: Instant,
    ) -> KeyManagerOutcome {
        self.dispatch_keydown(true, keystroke, items, now)
    }
    fn dispatch_keydown<I: ListItemMeta>(
        &mut self,
        allow_typeahead: bool,
        keystroke: &Keystroke,
        items: &[I],
        now: Instant,
    ) -> KeyManagerOutcome {
        let m: Modifiers = keystroke.modifiers;
        if allow_typeahead
            && self.typeahead_enabled
            && !m.control
            && !m.alt
            && !m.platform
            && !m.function
        {
            let iter = items
                .iter()
                .map(|i| (!i.is_disabled()).then(|| i.label()).flatten());
            match self
                .typeahead
                .handle_key(keystroke, self.active_index, iter, now)
            {
                TypeaheadOutcome::Match(ix) => {
                    self.active_index = Some(ix);
                    return KeyManagerOutcome::Activated(ix);
                }
                TypeaheadOutcome::NoMatch => return KeyManagerOutcome::Consumed,
                TypeaheadOutcome::NotHandled => {}
            }
        }
        if keystroke.modifiers.modified() || items.iter().all(ListItemMeta::is_disabled) {
            return KeyManagerOutcome::NotHandled;
        }
        let step = Directionality::new(self.direction).horizontal_step(keystroke.key.as_str());
        let next = match (self.orientation, keystroke.key.as_str()) {
            (Orientation::Vertical, "up") => self.set_previous_item_active(items),
            (Orientation::Vertical, "down") => self.set_next_item_active(items),
            (Orientation::Horizontal, _) if step == Some(-1) => {
                self.set_previous_item_active(items)
            }
            (Orientation::Horizontal, _) if step == Some(1) => self.set_next_item_active(items),
            (_, "home") if self.home_and_end => self.set_first_item_active(items),
            (_, "end") if self.home_and_end => self.set_last_item_active(items),
            (_, "pageup") if self.page_size.is_some() => {
                self.step_page(items, false, self.page_size.unwrap_or(1))
            }
            (_, "pagedown") if self.page_size.is_some() => {
                self.step_page(items, true, self.page_size.unwrap_or(1))
            }
            _ => return KeyManagerOutcome::NotHandled,
        };
        self.typeahead.reset();
        next.map_or(KeyManagerOutcome::Consumed, KeyManagerOutcome::Activated)
    }
}

macro_rules! deref_list_manager {
    ($ty:ident) => {
        impl Deref for $ty {
            type Target = ListKeyManager;
            fn deref(&self) -> &Self::Target {
                &self.inner
            }
        }
        impl DerefMut for $ty {
            fn deref_mut(&mut self) -> &mut Self::Target {
                &mut self.inner
            }
        }
    };
}

/// [`ListKeyManager`] specialization for `aria-activedescendant` composite widgets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActiveDescendantKeyManager {
    inner: ListKeyManager,
}
deref_list_manager!(ActiveDescendantKeyManager);

impl ActiveDescendantKeyManager {
    pub fn new() -> Self {
        Self {
            inner: ListKeyManager::new(),
        }
    }
    list_builders!();
    pub fn list(&self) -> &ListKeyManager {
        &self.inner
    }
    pub fn list_mut(&mut self) -> &mut ListKeyManager {
        &mut self.inner
    }
    pub fn is_active(&self, index: usize) -> bool {
        self.inner.active_item_index() == Some(index)
    }
    pub fn active_descendant_id(&self, item_ids: &[ElementId]) -> Option<ElementId> {
        self.inner
            .active_item_index()
            .and_then(|ix| item_ids.get(ix))
            .cloned()
    }
    pub fn apply_active_descendant<E: StatefulInteractiveElement>(&self, index: usize, el: E) -> E {
        if self.is_active(index) {
            el.aria_active_descendant()
        } else {
            el
        }
    }
}

/// [`ListKeyManager`] specialization that moves GPUI `FocusHandle` focus as the active item changes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FocusKeyManager {
    inner: ListKeyManager,
    focus_origin: FocusOrigin,
}
deref_list_manager!(FocusKeyManager);

impl FocusKeyManager {
    pub fn new() -> Self {
        Self {
            inner: ListKeyManager::new(),
            focus_origin: FocusOrigin::Program,
        }
    }
    forward_with_builders!((with_wrap, set_wrap, wrap: bool));
    pub fn focus_origin(&self) -> FocusOrigin {
        self.focus_origin
    }
    pub fn set_active_item_and_focus(
        &mut self,
        index: Option<usize>,
        handles: &[FocusHandle],
        origin: FocusOrigin,
        w: &mut Window,
        cx: &mut App,
    ) {
        self.inner.set_active_item(index);
        self.focus_origin = origin;
        self.focus_active(handles, w, cx);
    }
    pub fn focus_active(&self, handles: &[FocusHandle], window: &mut Window, cx: &mut App) {
        if let Some(h) = self
            .inner
            .active_item_index()
            .and_then(|ix| handles.get(ix))
        {
            h.focus(window, cx);
        }
    }
    pub fn on_keydown_with_handles<I: ListItemMeta>(
        &mut self,
        keystroke: &Keystroke,
        items: &[I],
        handles: &[FocusHandle],
        w: &mut Window,
        cx: &mut App,
    ) -> KeyManagerOutcome {
        let outcome = self.inner.on_keydown_in_window(keystroke, items, w, cx);
        if matches!(outcome, KeyManagerOutcome::Activated(_)) {
            self.focus_origin = FocusOrigin::Keyboard;
            self.focus_active(handles, w, cx);
        }
        outcome
    }
}

/// Politeness level for [`LiveAnnouncer`] screen-reader announcements.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AriaLivePoliteness {
    Off,
    #[default]
    Polite,
    Assertive,
}
impl AriaLivePoliteness {
    pub const fn to_accesskit(self) -> accesskit::Live {
        match self {
            Self::Off => accesskit::Live::Off,
            Self::Polite => accesskit::Live::Polite,
            Self::Assertive => accesskit::Live::Assertive,
        }
    }
}
impl From<AriaLivePoliteness> for accesskit::Live {
    fn from(value: AriaLivePoliteness) -> Self {
        value.to_accesskit()
    }
}

/// Snapshot of the latest announcement stored in [`LiveAnnouncer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveAnnouncement {
    pub message: SharedString,
    pub politeness: AriaLivePoliteness,
    pub epoch: u64,
}

/// Window-shared AccessKit live-region announcement service.
#[derive(Default)]
pub struct LiveAnnouncer {
    latest: Option<LiveAnnouncement>,
    epoch: u64,
    clear_task: Option<Task<()>>,
}
rv_core::impl_debug_non_exhaustive!(LiveAnnouncer, latest, epoch);
impl Global for LiveAnnouncer {}

impl LiveAnnouncer {
    pub fn announce(
        message: impl Into<SharedString>,
        politeness: AriaLivePoliteness,
        cx: &mut App,
    ) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
        }
        let msg = message.into();
        let a = cx.global_mut::<Self>();
        a.clear_task = None;
        a.latest = (politeness != AriaLivePoliteness::Off && !msg.is_empty()).then(|| {
            a.epoch = a.epoch.wrapping_add(1).max(1);
            LiveAnnouncement {
                message: msg,
                politeness,
                epoch: a.epoch,
            }
        });
        cx.refresh_windows();
    }
    pub fn announce_for(
        message: impl Into<SharedString>,
        politeness: AriaLivePoliteness,
        duration: Duration,
        cx: &mut App,
    ) {
        Self::announce(message, politeness, cx);
        let epoch = cx.global::<Self>().epoch;
        let task = cx.spawn(async move |cx| {
            cx.background_executor().timer(duration).await;
            cx.update(|cx| {
                if cx.try_global::<Self>().is_some_and(|a| a.epoch == epoch) {
                    Self::clear(cx);
                }
            });
        });
        cx.global_mut::<Self>().clear_task = Some(task);
    }
    pub fn clear(cx: &mut App) {
        if cx.has_global::<Self>() {
            let a = cx.global_mut::<Self>();
            a.clear_task = None;
            a.latest = None;
            cx.refresh_windows();
        }
    }
    pub fn current(cx: &App) -> Option<&LiveAnnouncement> {
        cx.try_global::<Self>().and_then(|a| a.latest.as_ref())
    }
    pub fn region(id: impl Into<ElementId>, cx: &App) -> LiveRegion {
        let (msg, politeness) = Self::current(cx)
            .map(|a| (a.message.clone(), a.politeness))
            .unwrap_or_default();
        let mut inner = div()
            .id(id)
            .test_support()
            .role(Role::Status)
            .size_0()
            .overflow_hidden();
        if !msg.is_empty() {
            inner = inner.aria_label(msg.clone()).aria_value(msg);
        }
        LiveRegion { inner, politeness }
    }
}

/// Zero-layout AccessKit live-region element built by [`LiveAnnouncer::region`].
pub struct LiveRegion {
    inner: ObservedElement<Stateful<Div>>,
    politeness: AriaLivePoliteness,
}
rv_core::impl_debug_non_exhaustive!(LiveRegion, politeness);

impl Element for LiveRegion {
    type RequestLayoutState = <ObservedElement<Stateful<Div>> as Element>::RequestLayoutState;
    type PrepaintState = <ObservedElement<Stateful<Div>> as Element>::PrepaintState;
    fn id(&self) -> Option<ElementId> {
        Element::id(&self.inner)
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        Element::source_location(&self.inner)
    }
    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        ins: Option<&InspectorElementId>,
        w: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.inner.request_layout(id, ins, w, cx)
    }
    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        ins: Option<&InspectorElementId>,
        b: Bounds<Pixels>,
        l: &mut Self::RequestLayoutState,
        w: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.inner.prepaint(id, ins, b, l, w, cx)
    }
    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        ins: Option<&InspectorElementId>,
        b: Bounds<Pixels>,
        l: &mut Self::RequestLayoutState,
        p: &mut Self::PrepaintState,
        w: &mut Window,
        cx: &mut App,
    ) {
        self.inner.paint(id, ins, b, l, p, w, cx);
    }
    fn a11y_role(&self) -> Option<Role> {
        self.inner.a11y_role()
    }
    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        self.inner.write_a11y_info(node);
        node.set_live(self.politeness.to_accesskit());
    }
    fn a11y_synthetic_children(
        &mut self,
        p: &mut Self::PrepaintState,
        builder: &mut gpui_kit::A11ySubtreeBuilder,
    ) {
        Element::a11y_synthetic_children(&mut self.inner, p, builder);
    }
}

/// Active OS or application high-contrast presentation mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HighContrastMode {
    #[default]
    None,
    BlackOnWhite,
    WhiteOnBlack,
}
impl HighContrastMode {
    pub const fn is_active(self) -> bool {
        !matches!(self, Self::None)
    }
}

#[derive(Default)]
struct GlobalHighContrast(Option<HighContrastMode>);
impl Global for GlobalHighContrast {}

/// Detects OS/env high-contrast hints and manages explicit GPUI high-contrast overrides.
#[derive(Debug)]
pub struct HighContrastModeDetector;
impl HighContrastModeDetector {
    pub fn detect() -> HighContrastMode {
        Self::detect_from_env(
            std::env::var("GTK_THEME").ok().as_deref(),
            std::env::var("RV_HIGH_CONTRAST").ok().as_deref(),
        )
    }
    pub fn detect_from_env(gtk_theme: Option<&str>, rv_hc: Option<&str>) -> HighContrastMode {
        match rv_hc.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("dark" | "white-on-black" | "1" | "true") => {
                return HighContrastMode::WhiteOnBlack;
            }
            Some("light" | "black-on-white") => return HighContrastMode::BlackOnWhite,
            Some("0" | "false" | "none") => return HighContrastMode::None,
            _ => {}
        }
        let low = gtk_theme.unwrap_or_default().to_ascii_lowercase();
        if low.contains("highcontrastinverse") || low.contains("high-contrast-inverse") {
            HighContrastMode::WhiteOnBlack
        } else if low.contains("highcontrast") || low.contains("high-contrast") {
            HighContrastMode::BlackOnWhite
        } else {
            HighContrastMode::None
        }
    }
    pub const fn from_theme_contrast(is_dark: bool, high_contrast: bool) -> HighContrastMode {
        match (high_contrast, is_dark) {
            (false, _) => HighContrastMode::None,
            (true, true) => HighContrastMode::WhiteOnBlack,
            (true, false) => HighContrastMode::BlackOnWhite,
        }
    }
    pub fn set_mode(mode: Option<HighContrastMode>, cx: &mut App) {
        cx.set_global(GlobalHighContrast(mode));
        cx.refresh_windows();
    }
    pub fn current(cx: &App) -> HighContrastMode {
        cx.try_global::<GlobalHighContrast>()
            .and_then(|g| g.0)
            .unwrap_or_else(Self::detect)
    }
    pub fn is_high_contrast(cx: &App) -> bool {
        Self::current(cx).is_active()
    }
    pub fn for_window(window: &Window, cx: &App) -> HighContrastMode {
        let dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        Self::from_theme_contrast(dark, Self::is_high_contrast(cx))
    }
}

/// Metadata describing whether a control is disabled, visible, focusable, and tabbable.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InteractivityMeta {
    pub disabled: bool,
    pub visible: bool,
    pub focusable: bool,
    pub tab_stop: bool,
    pub tab_index: isize,
}
impl InteractivityMeta {
    pub const fn tabbable() -> Self {
        Self {
            disabled: false,
            visible: true,
            focusable: true,
            tab_stop: true,
            tab_index: 0,
        }
    }
}

/// Checks disabled, visibility, focusability, and tab-order eligibility.
#[derive(Debug)]
pub struct InteractivityChecker;
impl InteractivityChecker {
    pub const fn is_disabled(disabled: bool) -> bool {
        disabled
    }
    pub fn is_visible(bounds: Bounds<Pixels>, visible: bool) -> bool {
        visible && bounds.size.width > px(0.) && bounds.size.height > px(0.)
    }
    pub const fn is_focusable(meta: &InteractivityMeta) -> bool {
        !meta.disabled && meta.visible && (meta.focusable || meta.tab_stop)
    }
    pub const fn is_tabbable(meta: &InteractivityMeta) -> bool {
        !meta.disabled && meta.visible && meta.tab_stop && meta.tab_index >= 0
    }
    pub fn is_focusable_handle(handle: &FocusHandle, disabled: bool, window: &Window) -> bool {
        !disabled && handle.is_rendered(window)
    }
    pub fn is_tabbable_handle(handle: &FocusHandle, disabled: bool, window: &Window) -> bool {
        !disabled && handle.tab_stop && handle.tab_index >= 0 && handle.is_rendered(window)
    }
    pub fn tab_order_indices(metas: &[InteractivityMeta]) -> Vec<usize> {
        let mut order: Vec<_> = metas
            .iter()
            .enumerate()
            .filter(|(_, m)| Self::is_tabbable(m))
            .map(|(ix, m)| (u8::from(m.tab_index == 0), m.tab_index, ix))
            .collect();
        order.sort();
        order.into_iter().map(|(_, _, ix)| ix).collect()
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn is_snapshot_visible(snapshot: &ElementSnapshot) -> bool {
        Self::is_visible(snapshot.bounds(), snapshot.visible())
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn is_snapshot_enabled(snapshot: &ElementSnapshot) -> bool {
        Self::is_snapshot_visible(snapshot) && snapshot.disabled() != Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, EmptyView, InteractiveElement, Render, TestAppContext};

    fn stroke(key: &str) -> Keystroke {
        Keystroke {
            modifiers: Modifiers::default(),
            key: key.to_owned(),
            key_char: (key.chars().count() == 1).then(|| key.to_owned()),
        }
    }

    #[gpui_kit::test]
    fn focus_trap_stack_pauses_lower_and_restores_focus_once(cx: &mut TestAppContext) {
        struct TrapHarness {
            origin: FocusHandle,
            trap: FocusTrap,
            btn_a: FocusHandle,
            btn_b: FocusHandle,
        }
        impl Render for TrapHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .child(
                        div()
                            .id("origin-btn")
                            .test_support()
                            .track_focus(&self.origin),
                    )
                    .child(
                        self.trap
                            .track(div().id("trap-root").test_support())
                            .child(div().id("btn-a").test_support().track_focus(&self.btn_a))
                            .child(div().id("btn-b").test_support().track_focus(&self.btn_b)),
                    )
            }
        }

        let (window, entity) = crate::test_support::open_test_window(cx, None, |_, cx| {
            cx.new(|cx| TrapHarness {
                origin: cx.focus_handle().tab_stop(true),
                trap: FocusTrap::new(cx),
                btn_a: cx.focus_handle().tab_stop(true),
                btn_b: cx.focus_handle().tab_stop(true),
            })
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let (origin, trap, btn_a, btn_b) = {
                let h = entity.read(cx);
                (
                    h.origin.clone(),
                    h.trap.clone(),
                    h.btn_a.clone(),
                    h.btn_b.clone(),
                )
            };
            origin.focus(window, cx);
            assert!(origin.is_focused(window));

            let outer_token = trap.push_active(window, cx);
            assert_eq!(FocusTrapStack::active_depth(window, cx), 1);
            assert!(!trap.is_paused(window, cx));

            let nested = FocusTrap::new(cx);
            let nested_token = nested.push_active(window, cx);
            assert!(trap.is_paused(window, cx));
            assert!(!nested.is_paused(window, cx));
            drop(nested_token);
            assert!(!trap.is_paused(window, cx));

            trap.focus_first_tabbable(window, cx);
            assert!(btn_a.is_focused(window));
            trap.trap_tab(&stroke("tab"), window, cx);
            assert!(btn_b.is_focused(window));
            trap.trap_tab(&stroke("tab"), window, cx);
            assert!(trap.root.contains_focused(window, cx));
            assert!(!origin.is_focused(window));

            let mut weak_origin = Some(origin.downgrade());
            trap.restore_focus_once(&mut weak_origin, window, cx);
            assert!(origin.is_focused(window));
            assert!(weak_origin.is_none());

            btn_b.focus(window, cx);
            trap.restore_focus_once(&mut weak_origin, window, cx);
            assert!(btn_b.is_focused(window));
            drop(outer_token);
            assert_eq!(FocusTrapStack::active_depth(window, cx), 0);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn focus_monitor_tracks_program_keyboard_mouse_and_blur(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        struct MonitorView {
            a: FocusHandle,
            b: FocusHandle,
        }
        impl Render for MonitorView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .child(div().id("mon-a").test_support().track_focus(&self.a))
                    .child(div().id("mon-b").test_support().track_focus(&self.b))
            }
        }

        let (window, entity) = crate::test_support::open_test_window(cx, None, |_, cx| {
            cx.new(|cx| MonitorView {
                a: cx.focus_handle().tab_stop(true),
                b: cx.focus_handle().tab_stop(true),
            })
        });

        let monitor = FocusMonitor::new();
        let observed = Rc::new(RefCell::new(Vec::<Option<FocusOrigin>>::new()));
        let observed_a = Rc::clone(&observed);
        let sub = cx
            .update_window(window, |_, window, cx| {
                window.activate_window();
                window.render_frame(cx);
                let a = entity.read(cx).a.clone();
                monitor.monitor(&a, window, cx, move |origin, _, _| {
                    observed_a.borrow_mut().push(origin);
                })
            })
            .unwrap();

        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            let (a, b) = {
                let v = entity.read(cx);
                (v.a.clone(), v.b.clone())
            };
            monitor.focus_via(&a, FocusOrigin::Keyboard, window, cx);
            window.render_frame(cx);
            assert_eq!(monitor.origin_of(&a), Some(FocusOrigin::Keyboard));
            assert!(monitor.is_keyboard_focused(&a));

            monitor.focus_via(&a, FocusOrigin::Mouse, window, cx);
            window.render_frame(cx);
            assert_eq!(monitor.origin_of(&a), Some(FocusOrigin::Mouse));

            b.focus(window, cx);
            window.render_frame(cx);
            assert_eq!(monitor.origin_of(&a), None);

            a.focus(window, cx);
            window.render_frame(cx);
            assert_eq!(monitor.origin_of(&a), Some(FocusOrigin::Program));

            window.press("tab", cx);
            window.render_frame(cx);
            assert_eq!(monitor.origin_of(&a), None);
            window.press("shift-tab", cx);
            window.render_frame(cx);
            assert_eq!(monitor.origin_of(&a), Some(FocusOrigin::Keyboard));
        })
        .unwrap();

        assert_eq!(
            observed.borrow().as_slice(),
            &[
                Some(FocusOrigin::Keyboard),
                Some(FocusOrigin::Mouse),
                None,
                Some(FocusOrigin::Program),
                None,
                Some(FocusOrigin::Keyboard),
            ]
        );
        drop(sub);
    }

    #[test]
    fn list_key_manager_handles_wrap_disabled_rtl_and_typeahead() {
        let items = [
            ListKeyItem::new("Alpha"),
            ListKeyItem::new("Blocked").disabled(true),
            ListKeyItem::new("Apricot"),
            ListKeyItem::new("Banana"),
        ];
        let mut km = ListKeyManager::new()
            .with_wrap(true)
            .with_home_and_end(true);
        let t0 = Instant::now();

        assert_eq!(km.set_next_item_active(&items), Some(0));
        assert_eq!(km.set_next_item_active(&items), Some(2));
        assert_eq!(km.set_next_item_active(&items), Some(3));
        assert_eq!(km.set_next_item_active(&items), Some(0));
        assert_eq!(km.set_previous_item_active(&items), Some(3));

        km.set_wrap(false);
        assert_eq!(
            km.on_keydown(&stroke("down"), &items, t0),
            KeyManagerOutcome::Consumed
        );
        assert_eq!(km.active_item_index(), Some(3));
        assert_eq!(
            km.on_keydown(&stroke("home"), &items, t0),
            KeyManagerOutcome::Activated(0)
        );
        assert_eq!(
            km.on_keydown(&stroke("end"), &items, t0),
            KeyManagerOutcome::Activated(3)
        );
        assert_eq!(
            km.on_keydown(&stroke("a"), &items, t0),
            KeyManagerOutcome::Activated(0)
        );
        assert_eq!(
            km.on_keydown(&stroke("p"), &items, t0 + Duration::from_millis(50)),
            KeyManagerOutcome::Activated(2)
        );

        let mut horiz = ListKeyManager::new()
            .with_horizontal_orientation(Direction::Rtl)
            .with_wrap(false);
        assert_eq!(
            horiz.on_keydown(&stroke("left"), &items, t0),
            KeyManagerOutcome::Activated(0)
        );
        assert_eq!(
            horiz.on_keydown(&stroke("left"), &items, t0),
            KeyManagerOutcome::Activated(2)
        );
        assert_eq!(
            horiz.on_keydown(&stroke("right"), &items, t0),
            KeyManagerOutcome::Activated(0)
        );

        let mut adkm = ActiveDescendantKeyManager::new().with_wrap(true);
        let ids = [
            ElementId::from("opt-0"),
            ElementId::from("opt-1"),
            ElementId::from("opt-2"),
            ElementId::from("opt-3"),
        ];
        adkm.set_active_item(Some(2));
        assert!(adkm.is_active(2));
        assert_eq!(
            adkm.active_descendant_id(&ids),
            Some(ElementId::from("opt-2"))
        );
    }

    #[gpui_kit::test]
    fn focus_key_manager_live_announcer_high_contrast_and_interactivity(cx: &mut TestAppContext) {
        struct Harness {
            handles: Vec<FocusHandle>,
            fkm: FocusKeyManager,
        }
        impl Render for Harness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .size_full()
                    .child(LiveAnnouncer::region("cdk-live-region", cx))
                    .children(self.handles.iter().enumerate().map(|(ix, handle)| {
                        div()
                            .id(SharedString::from(format!("fkm-item-{ix}")))
                            .test_support()
                            .track_focus(handle)
                    }))
            }
        }

        let (window, entity) = crate::test_support::open_test_window(cx, None, |_, cx| {
            cx.new(|cx| Harness {
                handles: vec![
                    cx.focus_handle().tab_stop(true),
                    cx.focus_handle().tab_stop(true),
                    cx.focus_handle().tab_stop(true),
                ],
                fkm: FocusKeyManager::new().with_wrap(true),
            })
        });

        let items = [("One", false), ("Two", true), ("Three", false)];
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let handles = entity.read(cx).handles.clone();
            let outcome = entity.update(cx, |h, cx| {
                h.fkm
                    .on_keydown_with_handles(&stroke("down"), &items, &handles, window, cx)
            });
            assert_eq!(outcome, KeyManagerOutcome::Activated(0));
            assert!(handles[0].is_focused(window));
            assert_eq!(entity.read(cx).fkm.focus_origin(), FocusOrigin::Keyboard);

            let outcome2 = entity.update(cx, |h, cx| {
                h.fkm
                    .on_keydown_with_handles(&stroke("down"), &items, &handles, window, cx)
            });
            assert_eq!(outcome2, KeyManagerOutcome::Activated(2));
            assert!(handles[2].is_focused(window));
            assert!(InteractivityChecker::is_tabbable_handle(
                &handles[0],
                false,
                window
            ));
            assert!(!InteractivityChecker::is_tabbable_handle(
                &handles[0],
                true,
                window
            ));

            LiveAnnouncer::announce("Track added", AriaLivePoliteness::Polite, cx);
            window.render_frame(cx);
            let live_snap = window.find("cdk-live-region");
            assert_eq!(live_snap.role(), Some(Role::Status));
            assert_eq!(live_snap.label(), Some("Track added"));

            LiveAnnouncer::clear(cx);
            window.render_frame(cx);
            assert_eq!(window.find("cdk-live-region").label(), None);

            LiveAnnouncer::announce_for(
                "Saved preset",
                AriaLivePoliteness::Assertive,
                Duration::from_millis(250),
                cx,
            );
            window.render_frame(cx);
            assert_eq!(window.find("cdk-live-region").label(), Some("Saved preset"));

            HighContrastModeDetector::set_mode(Some(HighContrastMode::WhiteOnBlack), cx);
            assert!(HighContrastModeDetector::is_high_contrast(cx));
            assert_eq!(
                HighContrastModeDetector::for_window(window, cx),
                HighContrastMode::BlackOnWhite
            );
            HighContrastModeDetector::set_mode(None, cx);
        })
        .unwrap();

        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("cdk-live-region").label(), None);
        })
        .unwrap();

        let order = InteractivityChecker::tab_order_indices(&[
            InteractivityMeta {
                tab_index: 0,
                ..InteractivityMeta::tabbable()
            },
            InteractivityMeta {
                tab_index: 2,
                ..InteractivityMeta::tabbable()
            },
            InteractivityMeta {
                tab_index: 1,
                ..InteractivityMeta::tabbable()
            },
            InteractivityMeta {
                disabled: true,
                tab_index: 1,
                ..InteractivityMeta::tabbable()
            },
            InteractivityMeta {
                tab_index: -1,
                ..InteractivityMeta::tabbable()
            },
        ]);
        assert_eq!(order, vec![2, 1, 0]);
        assert_eq!(
            HighContrastModeDetector::detect_from_env(Some("HighContrastInverse"), None),
            HighContrastMode::WhiteOnBlack
        );
        assert_eq!(
            HighContrastModeDetector::detect_from_env(Some("HighContrast"), None),
            HighContrastMode::BlackOnWhite
        );
        assert_eq!(
            HighContrastModeDetector::detect_from_env(None, Some("dark")),
            HighContrastMode::WhiteOnBlack
        );
        let _empty = cx.add_window(|_, _| EmptyView);
    }
}
