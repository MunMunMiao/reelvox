//! Headless collection primitives: [`SelectionModel`], [`SelectionChange`], [`DataSource`],
//! [`ArrayDataSource`], and [`UniqueSelectionDispatcher`].

use std::cell::RefCell;
use std::rc::Rc;

/// Change summary emitted by [`SelectionModel`] whenever its selected items change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionChange<T> {
    /// Items added to the selection in this mutation.
    pub added: Vec<T>,
    /// Items removed from the selection in this mutation.
    pub removed: Vec<T>,
}

impl<T> Default for SelectionChange<T> {
    fn default() -> Self {
        Self {
            added: Vec::new(),
            removed: Vec::new(),
        }
    }
}

impl<T> SelectionChange<T> {
    /// Returns `true` when no items were added or removed.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }
}

type SelectionListener<T> = Rc<dyn Fn(&SelectionChange<T>)>;

/// Headless single- or multi-item selection tracker preserving selection order.
pub struct SelectionModel<T: 'static> {
    multiple: bool,
    selected: Vec<T>,
    next_listener_id: u64,
    listeners: Vec<(u64, SelectionListener<T>)>,
    last_change: Option<SelectionChange<T>>,
}

impl<T: Clone + 'static> Clone for SelectionModel<T> {
    fn clone(&self) -> Self {
        Self {
            multiple: self.multiple,
            selected: self.selected.clone(),
            next_listener_id: self.next_listener_id,
            listeners: self.listeners.clone(),
            last_change: self.last_change.clone(),
        }
    }
}

impl<T: std::fmt::Debug + 'static> std::fmt::Debug for SelectionModel<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelectionModel")
            .field("multiple", &self.multiple)
            .field("selected", &self.selected)
            .field("listener_count", &self.listeners.len())
            .finish()
    }
}

impl<T: Clone + PartialEq + 'static> Default for SelectionModel<T> {
    fn default() -> Self {
        Self::new(false, Vec::new())
    }
}

impl<T: Clone + PartialEq + 'static> SelectionModel<T> {
    /// Creates a new selection model.
    ///
    /// When `multiple` is `false`, at most the first item of `initial` is retained.
    /// Duplicate items in `initial` are ignored while preserving order.
    pub fn new(multiple: bool, initial: Vec<T>) -> Self {
        let mut selected = Vec::new();
        if multiple {
            for item in initial {
                if !selected.contains(&item) {
                    selected.push(item);
                }
            }
        } else if let Some(first) = initial.into_iter().next() {
            selected.push(first);
        }
        Self {
            multiple,
            selected,
            next_listener_id: 1,
            listeners: Vec::new(),
            last_change: None,
        }
    }

    /// Convenience constructor for an empty single-selection model.
    pub fn single() -> Self {
        Self::new(false, Vec::new())
    }

    /// Convenience constructor for an empty multi-selection model.
    pub fn multiple() -> Self {
        Self::new(true, Vec::new())
    }

    /// Returns `true` when multiple values can be selected concurrently.
    pub fn is_multiple_selection(&self) -> bool {
        self.multiple
    }

    /// Returns the currently selected values in selection order.
    pub fn selected(&self) -> &[T] {
        &self.selected
    }

    /// Returns `true` if `value` is currently selected.
    pub fn is_selected(&self, value: &T) -> bool {
        self.selected.contains(value)
    }

    /// Returns `true` when at least one item is selected.
    pub fn has_value(&self) -> bool {
        !self.selected.is_empty()
    }

    /// Returns `true` when no items are selected.
    pub fn is_empty(&self) -> bool {
        self.selected.is_empty()
    }

    /// Returns the most recent emitted [`SelectionChange`], if any.
    pub fn last_change(&self) -> Option<&SelectionChange<T>> {
        self.last_change.as_ref()
    }

    /// Registers a listener invoked whenever the selection changes. Returns a listener id.
    pub fn on_change(&mut self, listener: impl Fn(&SelectionChange<T>) + 'static) -> u64 {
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

    fn emit_change(&mut self, added: Vec<T>, removed: Vec<T>) -> bool {
        if added.is_empty() && removed.is_empty() {
            return false;
        }
        let change = SelectionChange { added, removed };
        self.last_change = Some(change.clone());
        let listeners: Vec<_> = self.listeners.iter().map(|(_, cb)| Rc::clone(cb)).collect();
        for cb in listeners {
            cb(&change);
        }
        true
    }

    /// Selects `value`. Returns `true` if the selection changed.
    pub fn select(&mut self, value: T) -> bool {
        if self.is_selected(&value) {
            return false;
        }
        if self.multiple {
            self.selected.push(value.clone());
            self.emit_change(vec![value], Vec::new())
        } else {
            let removed = std::mem::take(&mut self.selected);
            self.selected.push(value.clone());
            self.emit_change(vec![value], removed)
        }
    }

    /// Selects all values from `values`. Returns `true` if the selection changed.
    pub fn select_many(&mut self, values: impl IntoIterator<Item = T>) -> bool {
        if self.multiple {
            let mut added = Vec::new();
            for value in values {
                if !self.selected.contains(&value) {
                    self.selected.push(value.clone());
                    added.push(value);
                }
            }
            self.emit_change(added, Vec::new())
        } else {
            let Some(last) = values.into_iter().last() else {
                return false;
            };
            self.select(last)
        }
    }

    /// Deselects `value`. Returns `true` if `value` was selected and removed.
    pub fn deselect(&mut self, value: &T) -> bool {
        let Some(pos) = self.selected.iter().position(|item| item == value) else {
            return false;
        };
        let removed = self.selected.remove(pos);
        self.emit_change(Vec::new(), vec![removed])
    }

    /// Deselects every value in `values`. Returns `true` if the selection changed.
    pub fn deselect_many<'a>(&mut self, values: impl IntoIterator<Item = &'a T>) -> bool
    where
        T: 'a,
    {
        let targets: Vec<&T> = values.into_iter().collect();
        if targets.is_empty() {
            return false;
        }
        let mut removed = Vec::new();
        let mut kept = Vec::with_capacity(self.selected.len());
        for item in self.selected.drain(..) {
            if targets.contains(&&item) {
                removed.push(item);
            } else {
                kept.push(item);
            }
        }
        self.selected = kept;
        self.emit_change(Vec::new(), removed)
    }

    /// Replaces the entire selection with `values`. Returns `true` if membership changed.
    pub fn set_selection(&mut self, values: impl IntoIterator<Item = T>) -> bool {
        let mut next = Vec::new();
        if self.multiple {
            for value in values {
                if !next.contains(&value) {
                    next.push(value);
                }
            }
        } else if let Some(first) = values.into_iter().next() {
            next.push(first);
        }

        let removed: Vec<T> = self
            .selected
            .iter()
            .filter(|item| !next.contains(item))
            .cloned()
            .collect();
        let added: Vec<T> = next
            .iter()
            .filter(|item| !self.selected.contains(item))
            .cloned()
            .collect();

        self.selected = next;
        self.emit_change(added, removed)
    }

    /// Toggles `value` between selected and unselected. Returns `true` if the selection changed.
    pub fn toggle(&mut self, value: T) -> bool {
        if self.is_selected(&value) {
            self.deselect(&value)
        } else {
            self.select(value)
        }
    }

    /// Toggles every unique item in `values`. Returns `true` if the selection changed.
    pub fn toggle_many(&mut self, values: impl IntoIterator<Item = T>) -> bool {
        let mut unique = Vec::new();
        for v in values {
            if !unique.contains(&v) {
                unique.push(v);
            }
        }
        if unique.is_empty() {
            return false;
        }
        if !self.multiple {
            let mut changed = false;
            for v in unique {
                if self.is_selected(&v) {
                    changed |= self.deselect(&v);
                } else {
                    changed |= self.select(v);
                }
            }
            return changed;
        }
        let mut added = Vec::new();
        let mut removed = Vec::new();
        for value in unique {
            if let Some(pos) = self.selected.iter().position(|item| item == &value) {
                removed.push(self.selected.remove(pos));
            } else {
                self.selected.push(value.clone());
                added.push(value);
            }
        }
        self.emit_change(added, removed)
    }

    /// Clears all selected values. Returns `true` if the selection was non-empty.
    pub fn clear(&mut self) -> bool {
        if self.selected.is_empty() {
            return false;
        }
        let removed = std::mem::take(&mut self.selected);
        self.emit_change(Vec::new(), removed)
    }
}

/// Abstract read interface for tabular, listbox, and tree data collections.
pub trait DataSource<T> {
    /// Total number of items currently available from this source.
    fn len(&self) -> usize;

    /// Returns `true` when [`Self::len`] is zero.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns a reference to the item at `index`, if in bounds.
    fn get(&self, index: usize) -> Option<&T>;

    /// Connects to the source and returns the current item slice.
    fn connect(&self) -> &[T];

    /// Releases any resources associated with an active connection.
    fn disconnect(&self) {}
}

/// In-memory vector-backed [`DataSource`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArrayDataSource<T> {
    data: Vec<T>,
}

impl<T> ArrayDataSource<T> {
    /// Creates an [`ArrayDataSource`] from `data`.
    pub fn new(data: Vec<T>) -> Self {
        Self { data }
    }

    /// Returns the underlying slice.
    pub fn data(&self) -> &[T] {
        &self.data
    }

    /// Replaces the backing items.
    pub fn set_data(&mut self, data: Vec<T>) {
        self.data = data;
    }

    /// Appends an item to the end of the source.
    pub fn push(&mut self, item: T) {
        self.data.push(item);
    }

    /// Removes all items from the source.
    pub fn clear(&mut self) {
        self.data.clear();
    }

    /// Returns the number of items.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Returns `true` when empty.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Returns a reference to the item at `index`, if in bounds.
    pub fn get(&self, index: usize) -> Option<&T> {
        self.data.get(index)
    }
}

impl<T> From<Vec<T>> for ArrayDataSource<T> {
    fn from(data: Vec<T>) -> Self {
        Self::new(data)
    }
}

impl<T> FromIterator<T> for ArrayDataSource<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        Self::new(iter.into_iter().collect())
    }
}

impl<T> DataSource<T> for ArrayDataSource<T> {
    fn len(&self) -> usize {
        self.data.len()
    }

    fn get(&self, index: usize) -> Option<&T> {
        self.data.get(index)
    }

    fn connect(&self) -> &[T] {
        &self.data
    }
}

impl<T> DataSource<T> for Vec<T> {
    fn len(&self) -> usize {
        Vec::len(self)
    }

    fn get(&self, index: usize) -> Option<&T> {
        <[T]>::get(self, index)
    }

    fn connect(&self) -> &[T] {
        self.as_slice()
    }
}

type UniqueSelectionCallback = Rc<dyn Fn(&str, &str)>;

#[derive(Default)]
struct UniqueSelectionInner {
    next_id: u64,
    listeners: Vec<(u64, UniqueSelectionCallback)>,
}

/// RAII registration token returned by [`UniqueSelectionDispatcher::listen`].
///
/// Unregisters the listener when dropped unless [`Self::detach`] was called.
pub struct UniqueSelectionToken {
    id: u64,
    inner: Option<Rc<RefCell<UniqueSelectionInner>>>,
}

impl std::fmt::Debug for UniqueSelectionToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UniqueSelectionToken")
            .field("id", &self.id)
            .field("active", &self.inner.is_some())
            .finish()
    }
}

impl UniqueSelectionToken {
    /// Keeps the listener registered for the lifetime of the dispatcher even after this token drops.
    pub fn detach(mut self) {
        self.inner = None;
    }

    /// Explicitly unregisters the listener immediately.
    pub fn unlisten(mut self) {
        self.remove_now();
    }

    fn remove_now(&mut self) {
        if let Some(inner) = self.inner.take() {
            let mut inner = inner.borrow_mut();
            inner.listeners.retain(|(id, _)| *id != self.id);
        }
    }
}

impl Drop for UniqueSelectionToken {
    fn drop(&mut self) {
        self.remove_now();
    }
}

/// Coordinates mutually-exclusive selection groups (such as single-expansion accordions)
/// across independent sibling items by broadcasting `(id, group_name)` notifications.
#[derive(Clone, Default)]
pub struct UniqueSelectionDispatcher {
    inner: Rc<RefCell<UniqueSelectionInner>>,
}

impl std::fmt::Debug for UniqueSelectionDispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UniqueSelectionDispatcher")
            .field("listener_count", &self.listener_count())
            .finish()
    }
}

impl UniqueSelectionDispatcher {
    /// Creates a new isolated [`UniqueSelectionDispatcher`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Broadcasts that item `id` in group `name` became selected.
    pub fn notify(&self, id: &str, name: &str) {
        let snapshot: Vec<UniqueSelectionCallback> = {
            let inner = self.inner.borrow();
            inner
                .listeners
                .iter()
                .map(|(_, cb)| Rc::clone(cb))
                .collect()
        };
        for cb in snapshot {
            cb(id, name);
        }
    }

    /// Registers a listener invoked whenever [`Self::notify`] is called.
    pub fn listen(&self, listener: impl Fn(&str, &str) + 'static) -> UniqueSelectionToken {
        let mut inner = self.inner.borrow_mut();
        let id = inner.next_id.wrapping_add(1).max(1);
        inner.next_id = id;
        inner.listeners.push((id, Rc::new(listener)));
        UniqueSelectionToken {
            id,
            inner: Some(Rc::clone(&self.inner)),
        }
    }

    /// Number of currently active listeners.
    pub fn listener_count(&self) -> usize {
        self.inner.borrow().listeners.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn selection_model_single_and_multiple_semantics() {
        let mut single = SelectionModel::new(false, vec![10, 20]);
        assert!(!single.is_multiple_selection());
        assert_eq!(single.selected(), &[10]);
        assert!(single.has_value());
        assert!(!single.is_empty());
        assert!(single.is_selected(&10));
        assert!(!single.is_selected(&20));

        // Selecting an already-selected item is a no-op.
        assert!(!single.select(10));

        let events = Rc::new(RefCell::new(Vec::<SelectionChange<i32>>::new()));
        let events_handle = Rc::clone(&events);
        let listener_id = single.on_change(move |change| {
            events_handle.borrow_mut().push(change.clone());
        });

        assert!(single.select(20));
        assert_eq!(single.selected(), &[20]);
        assert!(single.toggle(20));
        assert!(single.is_empty());
        assert!(!single.has_value());
        assert!(!single.clear());

        assert!(single.set_selection(vec![30, 40]));
        assert_eq!(single.selected(), &[30]);
        assert!(single.clear());
        assert!(single.is_empty());
        assert!(single.remove_listener(listener_id));

        assert_eq!(
            events.borrow().as_slice(),
            [
                SelectionChange {
                    added: vec![20],
                    removed: vec![10],
                },
                SelectionChange {
                    added: vec![],
                    removed: vec![20],
                },
                SelectionChange {
                    added: vec![30],
                    removed: vec![],
                },
                SelectionChange {
                    added: vec![],
                    removed: vec![30],
                },
            ]
        );

        let mut multi = SelectionModel::new(true, vec!["a", "b", "a"]);
        assert!(multi.is_multiple_selection());
        assert_eq!(multi.selected(), &["a", "b"]);
        assert!(multi.select_many(["b", "c", "d"]));
        assert_eq!(multi.selected(), &["a", "b", "c", "d"]);
        assert!(multi.deselect(&"b"));
        assert_eq!(multi.selected(), &["a", "c", "d"]);
        assert!(multi.toggle_many(["a", "e"]));
        assert_eq!(multi.selected(), &["c", "d", "e"]);
        assert!(multi.deselect_many(&["c", "e"]));
        assert_eq!(multi.selected(), &["d"]);
        assert!(!multi.set_selection(["d"]));
        assert!(multi.set_selection(["x", "y"]));
        assert_eq!(multi.selected(), &["x", "y"]);
    }

    #[test]
    fn array_data_source_and_unique_selection_dispatcher() {
        let mut ds = ArrayDataSource::new(vec!["alpha", "beta"]);
        assert_eq!(ds.len(), 2);
        assert!(!ds.is_empty());
        assert_eq!(ds.get(1), Some(&"beta"));
        assert_eq!(ds.get(2), None);
        assert_eq!(ds.connect(), &["alpha", "beta"]);
        ds.push("gamma");
        assert_eq!(ds.data(), &["alpha", "beta", "gamma"]);
        ds.set_data(vec!["only"]);
        assert_eq!(ds.len(), 1);
        ds.clear();
        assert!(ds.is_empty());

        let from_iter: ArrayDataSource<usize> = (0..3).collect();
        assert_eq!(from_iter.data(), &[0, 1, 2]);

        let dispatcher = UniqueSelectionDispatcher::new();
        let active_a = Rc::new(RefCell::new(true));
        let active_b = Rc::new(RefCell::new(false));
        let a_ref = Rc::clone(&active_a);
        let b_ref = Rc::clone(&active_b);

        let token_a = dispatcher.listen(move |id, name| {
            if name == "accordion-1" && id != "item-a" {
                *a_ref.borrow_mut() = false;
            }
        });
        let token_b = dispatcher.listen(move |id, name| {
            if name == "accordion-1" {
                *b_ref.borrow_mut() = id == "item-b";
            }
        });
        assert_eq!(dispatcher.listener_count(), 2);

        dispatcher.notify("item-b", "accordion-1");
        assert!(!*active_a.borrow());
        assert!(*active_b.borrow());

        // Re-entrant safety: notifying inside a listener does not panic.
        let disp_clone = dispatcher.clone();
        let token_reentrant = dispatcher.listen(move |id, name| {
            if id == "trigger" {
                disp_clone.notify("nested", name);
            }
        });
        dispatcher.notify("trigger", "other");
        drop(token_reentrant);

        token_a.unlisten();
        assert_eq!(dispatcher.listener_count(), 1);
        token_b.detach();
        assert_eq!(dispatcher.listener_count(), 1);
    }
}
