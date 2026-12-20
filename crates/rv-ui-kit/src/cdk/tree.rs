//! Headless Angular CDK-style tree primitives (`TreeControl`, `FlatTreeControl`,
//! `NestedTreeControl`, `FlatTreeNode`, `CdkTree`) with expand/collapse/descendants
//! and WAI-ARIA `Left`/`Right`/`Up`/`Down` keyboard navigation (including RTL mirroring).

use std::rc::Rc;

use gpui_kit::base::{A11yDisabledExt as _, StyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, Entity, FocusHandle, IntoElement, KeyDownEvent, Keystroke,
    MouseButton, ParentElement, RenderOnce, Role, SharedString, StyleRefinement, Styled, Window,
    accesskit, div,
};

use super::bidi::Direction;
use super::collections::SelectionModel;

/// Wrapper node pairing domain data `N` with flat hierarchy metadata (`level`, `expandable`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlatTreeNode<N> {
    pub data: N,
    pub level: usize,
    pub expandable: bool,
    pub disabled: bool,
}

impl<N> FlatTreeNode<N> {
    /// Creates a [`FlatTreeNode`] at `level`.
    pub const fn new(data: N, level: usize, expandable: bool) -> Self {
        Self {
            data,
            level,
            expandable,
            disabled: false,
        }
    }

    /// Marks this node disabled.
    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

/// Shared Angular CDK tree control contract for managing node expansion and descendants.
pub trait TreeControl<N: Clone + PartialEq + 'static> {
    /// Underlying expansion [`SelectionModel<N>`].
    fn expansion_model(&self) -> &SelectionModel<N>;
    /// Mutable expansion [`SelectionModel<N>`].
    fn expansion_model_mut(&mut self) -> &mut SelectionModel<N>;
    /// Root or flat backing nodes registered in this tree.
    fn data_nodes(&self) -> &[N];
    /// Replaces backing nodes in this tree.
    fn set_data_nodes(&mut self, nodes: Vec<N>);
    /// Returns `true` when `node` is currently expanded.
    fn is_expanded(&self, node: &N) -> bool;
    /// Toggles expansion for `node` and returns the new expanded state.
    fn toggle(&mut self, node: &N) -> bool;
    /// Expands `node`. Returns `true` if expansion state changed.
    fn expand(&mut self, node: &N) -> bool;
    /// Collapses `node`. Returns `true` if expansion state changed.
    fn collapse(&mut self, node: &N) -> bool;
    /// Expands every expandable non-disabled node in [`Self::data_nodes`].
    fn expand_all(&mut self);
    /// Collapses all expanded nodes.
    fn collapse_all(&mut self);
    /// Toggles expansion of `node` and all of its descendants together.
    fn toggle_descendants(&mut self, node: &N);
    /// Expands `node` and all of its descendants.
    fn expand_descendants(&mut self, node: &N);
    /// Collapses `node` and all of its descendants.
    fn collapse_descendants(&mut self, node: &N);
    /// Returns all descendants of `node` in depth-first pre-order.
    fn get_descendants(&self, node: &N) -> Vec<N>;
    /// Zero-based indentation depth of `node`.
    fn get_level(&self, node: &N) -> usize;
    /// Whether `node` can be expanded (has or may have children).
    fn is_expandable(&self, node: &N) -> bool;
    /// Whether `node` is disabled.
    fn is_disabled(&self, _node: &N) -> bool {
        false
    }
}

type LevelFn<N> = Rc<dyn Fn(&N) -> usize>;
type BoolFn<N> = Rc<dyn Fn(&N) -> bool>;
type ChildrenFn<N> = Rc<dyn Fn(&N) -> Vec<N>>;

/// Tree controller operating on a pre-flattened list of nodes with level & expandable accessors.
pub struct FlatTreeControl<N: Clone + PartialEq + 'static> {
    expansion_model: SelectionModel<N>,
    data_nodes: Vec<N>,
    get_level: LevelFn<N>,
    is_expandable: BoolFn<N>,
    is_disabled: Option<BoolFn<N>>,
}

impl<N: Clone + PartialEq + std::fmt::Debug + 'static> std::fmt::Debug for FlatTreeControl<N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FlatTreeControl")
            .field("data_nodes", &self.data_nodes.len())
            .field("expanded", &self.expansion_model.selected().len())
            .finish_non_exhaustive()
    }
}

impl<N: Clone + PartialEq + 'static> FlatTreeControl<N> {
    /// Creates a [`FlatTreeControl`] using caller-supplied `get_level` and `is_expandable` accessors.
    pub fn new(
        get_level: impl Fn(&N) -> usize + 'static,
        is_expandable: impl Fn(&N) -> bool + 'static,
    ) -> Self {
        Self {
            expansion_model: SelectionModel::multiple(),
            data_nodes: Vec::new(),
            get_level: Rc::new(get_level),
            is_expandable: Rc::new(is_expandable),
            is_disabled: None,
        }
    }

    /// Configures a disabled predicate for flat nodes.
    pub fn with_disabled(mut self, is_disabled: impl Fn(&N) -> bool + 'static) -> Self {
        self.is_disabled = Some(Rc::new(is_disabled));
        self
    }

    /// Computes currently visible `(data_index, &N)` pairs by hiding descendants of collapsed nodes.
    pub fn visible_entries(&self) -> Vec<(usize, &N)> {
        let mut out = Vec::new();
        let mut collapsed_parent_level: Option<usize> = None;

        for (ix, node) in self.data_nodes.iter().enumerate() {
            let level = (self.get_level)(node);
            if let Some(hidden_level) = collapsed_parent_level {
                if level > hidden_level {
                    continue;
                }
                collapsed_parent_level = None;
            }
            out.push((ix, node));
            if (self.is_expandable)(node) && !self.is_expanded(node) {
                collapsed_parent_level = Some(level);
            }
        }
        out
    }

    /// Returns the index inside `visible_entries` of the nearest visible ancestor of `visible_ix`.
    pub fn visible_parent_index(
        &self,
        visible: &[(usize, &N)],
        visible_ix: usize,
    ) -> Option<usize> {
        let &(_, current) = visible.get(visible_ix)?;
        let cur_level = (self.get_level)(current);
        if cur_level == 0 {
            return None;
        }
        (0..visible_ix)
            .rev()
            .find(|&ix| (self.get_level)(visible[ix].1) < cur_level)
    }
}

impl<T: Clone + PartialEq + 'static> FlatTreeControl<FlatTreeNode<T>> {
    /// Convenience constructor for [`FlatTreeNode<T>`] items reading `level`, `expandable`, and `disabled`.
    pub fn for_flat_nodes() -> Self {
        Self::new(|n| n.level, |n| n.expandable).with_disabled(|n| n.disabled)
    }
}

impl<N: Clone + PartialEq + 'static> TreeControl<N> for FlatTreeControl<N> {
    fn expansion_model(&self) -> &SelectionModel<N> {
        &self.expansion_model
    }

    fn expansion_model_mut(&mut self) -> &mut SelectionModel<N> {
        &mut self.expansion_model
    }

    fn data_nodes(&self) -> &[N] {
        &self.data_nodes
    }

    fn set_data_nodes(&mut self, nodes: Vec<N>) {
        self.data_nodes = nodes;
    }

    fn is_expanded(&self, node: &N) -> bool {
        self.expansion_model.is_selected(node)
    }

    fn toggle(&mut self, node: &N) -> bool {
        if self.is_disabled(node) || !self.is_expandable(node) {
            return self.is_expanded(node);
        }
        self.expansion_model.toggle(node.clone());
        self.is_expanded(node)
    }

    fn expand(&mut self, node: &N) -> bool {
        if self.is_disabled(node) || !self.is_expandable(node) {
            return false;
        }
        self.expansion_model.select(node.clone())
    }

    fn collapse(&mut self, node: &N) -> bool {
        self.expansion_model.deselect(node)
    }

    fn expand_all(&mut self) {
        let to_expand: Vec<N> = self
            .data_nodes
            .iter()
            .filter(|n| (self.is_expandable)(n) && !self.is_disabled(n))
            .cloned()
            .collect();
        self.expansion_model.select_many(to_expand);
    }

    fn collapse_all(&mut self) {
        self.expansion_model.clear();
    }

    fn toggle_descendants(&mut self, node: &N) {
        if self.is_expanded(node) {
            self.collapse_descendants(node);
        } else {
            self.expand_descendants(node);
        }
    }

    fn expand_descendants(&mut self, node: &N) {
        if self.is_disabled(node) {
            return;
        }
        let mut batch = Vec::new();
        if (self.is_expandable)(node) {
            batch.push(node.clone());
        }
        for desc in self.get_descendants(node) {
            if (self.is_expandable)(&desc) && !self.is_disabled(&desc) {
                batch.push(desc);
            }
        }
        self.expansion_model.select_many(batch);
    }

    fn collapse_descendants(&mut self, node: &N) {
        let descendants = self.get_descendants(node);
        self.expansion_model.deselect(node);
        self.expansion_model.deselect_many(descendants.iter());
    }

    fn get_descendants(&self, node: &N) -> Vec<N> {
        let Some(start) = self.data_nodes.iter().position(|n| n == node) else {
            return Vec::new();
        };
        let root_level = (self.get_level)(&self.data_nodes[start]);
        let mut out = Vec::new();
        for item in &self.data_nodes[(start + 1)..] {
            if (self.get_level)(item) <= root_level {
                break;
            }
            out.push(item.clone());
        }
        out
    }

    fn get_level(&self, node: &N) -> usize {
        (self.get_level)(node)
    }

    fn is_expandable(&self, node: &N) -> bool {
        (self.is_expandable)(node)
    }

    fn is_disabled(&self, node: &N) -> bool {
        self.is_disabled.as_ref().is_some_and(|f| f(node))
    }
}

/// Tree controller operating on nested hierarchical nodes via a `get_children` accessor.
pub struct NestedTreeControl<N: Clone + PartialEq + 'static> {
    expansion_model: SelectionModel<N>,
    data_nodes: Vec<N>,
    get_children: ChildrenFn<N>,
    is_disabled: Option<BoolFn<N>>,
}

impl<N: Clone + PartialEq + std::fmt::Debug + 'static> std::fmt::Debug for NestedTreeControl<N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NestedTreeControl")
            .field("roots", &self.data_nodes.len())
            .field("expanded", &self.expansion_model.selected().len())
            .finish_non_exhaustive()
    }
}

impl<N: Clone + PartialEq + 'static> NestedTreeControl<N> {
    /// Creates a [`NestedTreeControl`] using `get_children` to traverse child lists.
    pub fn new(get_children: impl Fn(&N) -> Vec<N> + 'static) -> Self {
        Self {
            expansion_model: SelectionModel::multiple(),
            data_nodes: Vec::new(),
            get_children: Rc::new(get_children),
            is_disabled: None,
        }
    }

    /// Configures a disabled predicate for nested nodes.
    pub fn with_disabled(mut self, is_disabled: impl Fn(&N) -> bool + 'static) -> Self {
        self.is_disabled = Some(Rc::new(is_disabled));
        self
    }

    /// Projects currently visible expanded nodes into [`FlatTreeNode<N>`] entries in pre-order.
    pub fn visible_flat_nodes(&self) -> Vec<FlatTreeNode<N>> {
        let mut out = Vec::new();
        for root in &self.data_nodes {
            self.collect_visible(root, 0, &mut out);
        }
        out
    }

    fn collect_visible(&self, node: &N, level: usize, out: &mut Vec<FlatTreeNode<N>>) {
        let children = (self.get_children)(node);
        let expandable = !children.is_empty();
        let disabled = self.is_disabled(node);
        out.push(FlatTreeNode::new(node.clone(), level, expandable).disabled(disabled));
        if expandable && self.is_expanded(node) {
            for child in &children {
                self.collect_visible(child, level + 1, out);
            }
        }
    }

    fn collect_all_nodes(&self, node: &N, out: &mut Vec<N>) {
        out.push(node.clone());
        for child in (self.get_children)(node) {
            self.collect_all_nodes(&child, out);
        }
    }

    fn find_level(&self, current: &N, target: &N, level: usize) -> Option<usize> {
        if current == target {
            return Some(level);
        }
        for child in (self.get_children)(current) {
            if let Some(found) = self.find_level(&child, target, level + 1) {
                return Some(found);
            }
        }
        None
    }
}

impl<N: Clone + PartialEq + 'static> TreeControl<N> for NestedTreeControl<N> {
    fn expansion_model(&self) -> &SelectionModel<N> {
        &self.expansion_model
    }

    fn expansion_model_mut(&mut self) -> &mut SelectionModel<N> {
        &mut self.expansion_model
    }

    fn data_nodes(&self) -> &[N] {
        &self.data_nodes
    }

    fn set_data_nodes(&mut self, nodes: Vec<N>) {
        self.data_nodes = nodes;
    }

    fn is_expanded(&self, node: &N) -> bool {
        self.expansion_model.is_selected(node)
    }

    fn toggle(&mut self, node: &N) -> bool {
        if self.is_disabled(node) || !self.is_expandable(node) {
            return self.is_expanded(node);
        }
        self.expansion_model.toggle(node.clone());
        self.is_expanded(node)
    }

    fn expand(&mut self, node: &N) -> bool {
        if self.is_disabled(node) || !self.is_expandable(node) {
            return false;
        }
        self.expansion_model.select(node.clone())
    }

    fn collapse(&mut self, node: &N) -> bool {
        self.expansion_model.deselect(node)
    }

    fn expand_all(&mut self) {
        let mut all = Vec::new();
        for root in &self.data_nodes {
            self.collect_all_nodes(root, &mut all);
        }
        let expandable: Vec<N> = all
            .into_iter()
            .filter(|n| self.is_expandable(n) && !self.is_disabled(n))
            .collect();
        self.expansion_model.select_many(expandable);
    }

    fn collapse_all(&mut self) {
        self.expansion_model.clear();
    }

    fn toggle_descendants(&mut self, node: &N) {
        if self.is_expanded(node) {
            self.collapse_descendants(node);
        } else {
            self.expand_descendants(node);
        }
    }

    fn expand_descendants(&mut self, node: &N) {
        if self.is_disabled(node) {
            return;
        }
        let mut batch = Vec::new();
        if self.is_expandable(node) {
            batch.push(node.clone());
        }
        for desc in self.get_descendants(node) {
            if self.is_expandable(&desc) && !self.is_disabled(&desc) {
                batch.push(desc);
            }
        }
        self.expansion_model.select_many(batch);
    }

    fn collapse_descendants(&mut self, node: &N) {
        let descendants = self.get_descendants(node);
        self.expansion_model.deselect(node);
        self.expansion_model.deselect_many(descendants.iter());
    }

    fn get_descendants(&self, node: &N) -> Vec<N> {
        let mut out = Vec::new();
        for child in (self.get_children)(node) {
            self.collect_all_nodes(&child, &mut out);
        }
        out
    }

    fn get_level(&self, node: &N) -> usize {
        for root in &self.data_nodes {
            if let Some(level) = self.find_level(root, node, 0) {
                return level;
            }
        }
        0
    }

    fn is_expandable(&self, node: &N) -> bool {
        !(self.get_children)(node).is_empty()
    }

    fn is_disabled(&self, node: &N) -> bool {
        self.is_disabled.as_ref().is_some_and(|f| f(node))
    }
}

/// Outcome of handling a WAI-ARIA tree keystroke on visible tree nodes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TreeKeyOutcome {
    pub handled: bool,
    pub active_index: Option<usize>,
    pub expanded_changed: bool,
    pub selection_changed: bool,
}

/// Manages active focus index, node selection, and keyboard Left/Right/Up/Down navigation
/// over a [`TreeControl<N>`].
pub struct TreeNavigationState<N: Clone + PartialEq + 'static> {
    selection: SelectionModel<N>,
    active_index: Option<usize>,
    wrap: bool,
}

impl<N: Clone + PartialEq + std::fmt::Debug + 'static> std::fmt::Debug for TreeNavigationState<N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TreeNavigationState")
            .field("active_index", &self.active_index)
            .field("selected_len", &self.selection.selected().len())
            .field("wrap", &self.wrap)
            .finish()
    }
}

impl<N: Clone + PartialEq + 'static> Default for TreeNavigationState<N> {
    fn default() -> Self {
        Self::new(false)
    }
}

impl<N: Clone + PartialEq + 'static> TreeNavigationState<N> {
    /// Creates a new [`TreeNavigationState`] (`multiple == false` for single node selection).
    pub fn new(multiple: bool) -> Self {
        Self {
            selection: SelectionModel::new(multiple, Vec::new()),
            active_index: None,
            wrap: false,
        }
    }

    /// Sets whether Up/Down wrap around at the top and bottom of the visible tree.
    pub fn with_wrap(mut self, wrap: bool) -> Self {
        self.wrap = wrap;
        self
    }

    /// Active visible row index, if any.
    pub const fn active_index(&self) -> Option<usize> {
        self.active_index
    }

    /// Sets the active visible row index directly.
    pub fn set_active_index(&mut self, index: Option<usize>) {
        self.active_index = index;
    }

    /// Underlying node selection model.
    pub const fn selection(&self) -> &SelectionModel<N> {
        &self.selection
    }

    /// Mutable node selection model.
    pub fn selection_mut(&mut self) -> &mut SelectionModel<N> {
        &mut self.selection
    }

    /// Selected nodes slice.
    pub fn selected(&self) -> &[N] {
        self.selection.selected()
    }

    /// Returns `true` if `node` is currently selected.
    pub fn is_selected(&self, node: &N) -> bool {
        self.selection.is_selected(node)
    }

    /// Handles `up`/`down`/`left`/`right`/`home`/`end`/`enter`/`space` against visible tree entries.
    pub fn handle_flat_key_down(
        &mut self,
        control: &mut FlatTreeControl<N>,
        keystroke: &Keystroke,
        direction: Direction,
    ) -> TreeKeyOutcome {
        let visible_nodes: Vec<N> = control
            .visible_entries()
            .into_iter()
            .map(|(_, n)| n.clone())
            .collect();
        self.handle_visible_key_down(control, &visible_nodes, keystroke, direction)
    }

    /// Handles `up`/`down`/`left`/`right`/`home`/`end`/`enter`/`space` against a [`NestedTreeControl<N>`].
    pub fn handle_nested_key_down(
        &mut self,
        control: &mut NestedTreeControl<N>,
        keystroke: &Keystroke,
        direction: Direction,
    ) -> TreeKeyOutcome {
        let visible_nodes: Vec<N> = control
            .visible_flat_nodes()
            .into_iter()
            .map(|flat| flat.data)
            .collect();
        self.handle_visible_key_down(control, &visible_nodes, keystroke, direction)
    }

    fn first_enabled<C: TreeControl<N>>(control: &C, visible: &[N]) -> Option<usize> {
        visible.iter().position(|n| !control.is_disabled(n))
    }

    fn last_enabled<C: TreeControl<N>>(control: &C, visible: &[N]) -> Option<usize> {
        visible.iter().rposition(|n| !control.is_disabled(n))
    }

    fn step_enabled<C: TreeControl<N>>(
        &self,
        control: &C,
        visible: &[N],
        current: usize,
        delta: isize,
    ) -> Option<usize> {
        let len = visible.len();
        if len == 0 {
            return None;
        }
        let mut cursor = current as isize;
        for _ in 0..len {
            cursor += delta;
            if self.wrap {
                cursor = cursor.rem_euclid(len as isize);
            } else if cursor < 0 || cursor >= len as isize {
                return None;
            }
            let ix = cursor as usize;
            if !control.is_disabled(&visible[ix]) {
                return Some(ix);
            }
        }
        None
    }

    fn parent_visible_index<C: TreeControl<N>>(
        control: &C,
        visible: &[N],
        visible_ix: usize,
    ) -> Option<usize> {
        let cur_level = control.get_level(&visible[visible_ix]);
        if cur_level == 0 {
            return None;
        }
        (0..visible_ix).rev().find(|&ix| {
            control.get_level(&visible[ix]) < cur_level && !control.is_disabled(&visible[ix])
        })
    }

    fn handle_visible_key_down<C: TreeControl<N>>(
        &mut self,
        control: &mut C,
        visible: &[N],
        keystroke: &Keystroke,
        direction: Direction,
    ) -> TreeKeyOutcome {
        if visible.is_empty()
            || keystroke.modifiers.control
            || keystroke.modifiers.alt
            || keystroke.modifiers.platform
        {
            return TreeKeyOutcome::default();
        }
        let current = self
            .active_index
            .filter(|&ix| ix < visible.len() && !control.is_disabled(&visible[ix]))
            .or_else(|| Self::first_enabled(control, visible));
        let Some(cur) = current else {
            return TreeKeyOutcome::default();
        };

        let key = keystroke.key.as_str();
        if let Some(step) = direction.horizontal_step(key) {
            let node = &visible[cur];
            let expandable = control.is_expandable(node);
            let expanded = control.is_expanded(node);
            if step > 0 {
                // Forward (Right in LTR, Left in RTL): expand collapsed branch, or enter first child.
                if expandable && !expanded {
                    let changed = control.expand(node);
                    self.active_index = Some(cur);
                    return TreeKeyOutcome {
                        handled: true,
                        active_index: self.active_index,
                        expanded_changed: changed,
                        selection_changed: false,
                    };
                }
                if expandable && expanded {
                    let next_child = visible.get(cur + 1).is_some_and(|child| {
                        control.get_level(child) > control.get_level(node)
                            && !control.is_disabled(child)
                    });
                    if next_child {
                        self.active_index = Some(cur + 1);
                        return TreeKeyOutcome {
                            handled: true,
                            active_index: self.active_index,
                            expanded_changed: false,
                            selection_changed: false,
                        };
                    }
                }
            } else {
                // Backward (Left in LTR, Right in RTL): collapse expanded branch, or jump to parent.
                if expandable && expanded {
                    let changed = control.collapse(node);
                    self.active_index = Some(cur);
                    return TreeKeyOutcome {
                        handled: true,
                        active_index: self.active_index,
                        expanded_changed: changed,
                        selection_changed: false,
                    };
                }
                if let Some(parent_ix) = Self::parent_visible_index(control, visible, cur) {
                    self.active_index = Some(parent_ix);
                    return TreeKeyOutcome {
                        handled: true,
                        active_index: self.active_index,
                        expanded_changed: false,
                        selection_changed: false,
                    };
                }
            }
            return TreeKeyOutcome {
                handled: true,
                active_index: Some(cur),
                expanded_changed: false,
                selection_changed: false,
            };
        }

        match key {
            "down" => {
                let next = if self.active_index.is_none() {
                    Some(cur)
                } else {
                    self.step_enabled(control, visible, cur, 1).or(Some(cur))
                };
                self.active_index = next;
                TreeKeyOutcome {
                    handled: true,
                    active_index: next,
                    expanded_changed: false,
                    selection_changed: false,
                }
            }
            "up" => {
                let prev = if self.active_index.is_none() {
                    Some(cur)
                } else {
                    self.step_enabled(control, visible, cur, -1).or(Some(cur))
                };
                self.active_index = prev;
                TreeKeyOutcome {
                    handled: true,
                    active_index: prev,
                    expanded_changed: false,
                    selection_changed: false,
                }
            }
            "home" => {
                self.active_index = Self::first_enabled(control, visible);
                TreeKeyOutcome {
                    handled: true,
                    active_index: self.active_index,
                    expanded_changed: false,
                    selection_changed: false,
                }
            }
            "end" => {
                self.active_index = Self::last_enabled(control, visible);
                TreeKeyOutcome {
                    handled: true,
                    active_index: self.active_index,
                    expanded_changed: false,
                    selection_changed: false,
                }
            }
            "enter" | "space" | " " => {
                let node = visible[cur].clone();
                let changed = if self.selection.is_multiple_selection() {
                    self.selection.toggle(node)
                } else {
                    self.selection.select(node)
                };
                self.active_index = Some(cur);
                TreeKeyOutcome {
                    handled: true,
                    active_index: self.active_index,
                    expanded_changed: false,
                    selection_changed: changed,
                }
            }
            _ => TreeKeyOutcome::default(),
        }
    }
}

/// Snapshot passed to [`CdkTree`] item render callbacks for each visible tree node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CdkTreeNodeContext {
    pub visible_index: usize,
    pub level: usize,
    pub expandable: bool,
    pub expanded: bool,
    pub selected: bool,
    pub active: bool,
    pub disabled: bool,
}

type TreeNodeRenderer<N> = Rc<dyn Fn(&N, &CdkTreeNodeContext, &mut Window, &mut App) -> AnyElement>;
type TreeNodeLabel<N> = Rc<dyn Fn(&N) -> SharedString>;
type TreeNodeId<N> = Rc<dyn Fn(&N, usize) -> ElementId>;

/// Headless WAI-ARIA flat tree view (`Role::Tree` / `Role::TreeItem`) backed by
/// [`FlatTreeControl<N>`] and [`TreeNavigationState<N>`].
#[derive(IntoElement)]
pub struct CdkTree<N: Clone + PartialEq + 'static> {
    id: ElementId,
    control: Entity<FlatTreeControl<N>>,
    nav: Option<Entity<TreeNavigationState<N>>>,
    aria_label: Option<SharedString>,
    focus_handle: Option<FocusHandle>,
    node_id: Option<TreeNodeId<N>>,
    node_label: Option<TreeNodeLabel<N>>,
    render_node: TreeNodeRenderer<N>,
    style: StyleRefinement,
}

impl<N: Clone + PartialEq + std::fmt::Debug + 'static> std::fmt::Debug for CdkTree<N> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdkTree")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl<N: Clone + PartialEq + 'static> CdkTree<N> {
    /// Creates a headless [`CdkTree`] bound to a [`FlatTreeControl<N>`] entity.
    pub fn new(
        id: impl Into<ElementId>,
        control: Entity<FlatTreeControl<N>>,
        render_node: impl Fn(&N, &CdkTreeNodeContext, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            control,
            nav: None,
            aria_label: None,
            focus_handle: None,
            node_id: None,
            node_label: None,
            render_node: Rc::new(render_node),
            style: StyleRefinement::default(),
        }
    }

    /// Connects an external [`TreeNavigationState<N>`] entity.
    pub fn navigation(mut self, nav: Entity<TreeNavigationState<N>>) -> Self {
        self.nav = Some(nav);
        self
    }

    /// Sets the accessible label on the `Role::Tree` root.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    /// Binds a caller-owned focus handle to the `Role::Tree` root.
    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus_handle = Some(handle.clone());
        self
    }

    /// Customizes each visible node's `ElementId`.
    pub fn node_id(mut self, f: impl Fn(&N, usize) -> ElementId + 'static) -> Self {
        self.node_id = Some(Rc::new(f));
        self
    }

    /// Customizes each visible node's accessibility label.
    pub fn node_label(mut self, f: impl Fn(&N) -> SharedString + 'static) -> Self {
        self.node_label = Some(Rc::new(f));
        self
    }
}

impl<N: Clone + PartialEq + 'static> Styled for CdkTree<N> {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl<N: Clone + PartialEq + 'static> RenderOnce for CdkTree<N> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let nav = self.nav.unwrap_or_else(|| {
            window
                .use_keyed_state((self.id.clone(), "cdk-tree-nav"), cx, |_, _| {
                    TreeNavigationState::new(false)
                })
                .clone()
        });
        let focus = self.focus_handle.unwrap_or_else(|| {
            window
                .use_keyed_state((self.id.clone(), "cdk-tree-focus"), cx, |_, cx| {
                    cx.focus_handle()
                })
                .read(cx)
                .clone()
        });

        let rows: Vec<(N, usize, bool, bool, bool)> = {
            let ctrl = self.control.read(cx);
            ctrl.visible_entries()
                .into_iter()
                .map(|(_, node)| {
                    (
                        node.clone(),
                        ctrl.get_level(node),
                        ctrl.is_expandable(node),
                        ctrl.is_expanded(node),
                        ctrl.is_disabled(node),
                    )
                })
                .collect()
        };

        let active_ix = nav.read(cx).active_index();
        let total = rows.len();
        let parent_view = window.current_view();
        let direction = Direction::global(cx);
        let ctrl_key = self.control.clone();
        let nav_key = nav.clone();

        let mut tree = div()
            .id(self.id.clone())
            .test_support()
            .track_focus(&focus)
            .role(Role::Tree)
            .aria_orientation(accesskit::Orientation::Vertical)
            .when_some(self.aria_label, |el, l| el.aria_label(l))
            .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                if ev.is_held {
                    return;
                }
                let outcome = nav_key.update(cx, |nav_state, cx| {
                    ctrl_key.update(cx, |ctrl_state, _| {
                        nav_state.handle_flat_key_down(ctrl_state, &ev.keystroke, direction)
                    })
                });
                if outcome.handled {
                    cx.notify(parent_view);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            })
            .refine_style(&self.style);

        for (vis_ix, (node, level, expandable, expanded, disabled)) in rows.into_iter().enumerate()
        {
            let selected = nav.read(cx).is_selected(&node);
            let active = !disabled && active_ix == Some(vis_ix);
            let item_id = self.node_id.as_ref().map_or_else(
                || {
                    ElementId::from((
                        self.id.clone(),
                        SharedString::from(format!("node-{vis_ix}")),
                    ))
                },
                |f| f(&node, vis_ix),
            );
            let label = self.node_label.as_ref().map(|f| f(&node));
            let ctx = CdkTreeNodeContext {
                visible_index: vis_ix,
                level,
                expandable,
                expanded,
                selected,
                active,
                disabled,
            };
            let content = (self.render_node)(&node, &ctx, window, cx);

            let ctrl_click = self.control.clone();
            let nav_click = nav.clone();
            let focus_click = focus.clone();
            let node_click = node.clone();

            let row = div()
                .id(item_id)
                .test_support()
                .role(Role::TreeItem)
                .aria_level(level + 1)
                .aria_selected(selected)
                .aria_position_in_set(vis_ix + 1)
                .aria_size_of_set(total)
                .when(expandable, |el| el.aria_expanded(expanded))
                .when(active, |el| el.aria_active_descendant())
                .when_some(label, |el, l| el.aria_label(l))
                .when(!disabled, |el| {
                    el.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        focus_click.focus(window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(move |_, _, cx| {
                        nav_click.update(cx, |n, _| {
                            n.set_active_index(Some(vis_ix));
                            n.selection_mut().select(node_click.clone());
                        });
                        if expandable {
                            ctrl_click.update(cx, |c, _| {
                                c.toggle(&node_click);
                            });
                        }
                        cx.notify(parent_view);
                    })
                })
                .child(content)
                .a11y_disabled(disabled);

            tree = tree.child(row);
        }

        tree
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, px, size};

    #[test]
    fn flat_and_nested_tree_controls_expand_collapse_and_query_descendants() {
        let mut flat = FlatTreeControl::for_flat_nodes();
        let root = FlatTreeNode::new("root", 0, true);
        let child_a = FlatTreeNode::new("child-a", 1, true);
        let leaf_a1 = FlatTreeNode::new("leaf-a1", 2, false);
        let sibling = FlatTreeNode::new("sibling", 0, false);
        flat.set_data_nodes(vec![
            root.clone(),
            child_a.clone(),
            leaf_a1.clone(),
            sibling.clone(),
        ]);

        assert_eq!(
            flat.get_descendants(&root),
            vec![child_a.clone(), leaf_a1.clone()]
        );
        assert_eq!(
            flat.visible_entries()
                .into_iter()
                .map(|(_, n)| n.data)
                .collect::<Vec<_>>(),
            vec!["root", "sibling"]
        );

        flat.expand_descendants(&root);
        assert_eq!(
            flat.visible_entries()
                .into_iter()
                .map(|(_, n)| n.data)
                .collect::<Vec<_>>(),
            vec!["root", "child-a", "leaf-a1", "sibling"]
        );

        flat.collapse_descendants(&root);
        assert!(!flat.is_expanded(&child_a));
        assert_eq!(flat.visible_entries().len(), 2);

        #[derive(Clone, PartialEq, Debug)]
        struct NestedNode {
            id: &'static str,
            children: Vec<NestedNode>,
        }
        let tree_data = NestedNode {
            id: "albums",
            children: vec![NestedNode {
                id: "flac",
                children: vec![NestedNode {
                    id: "track-1",
                    children: vec![],
                }],
            }],
        };
        let mut nested = NestedTreeControl::new(|n: &NestedNode| n.children.clone());
        nested.set_data_nodes(vec![tree_data.clone()]);
        assert_eq!(nested.get_descendants(&tree_data).len(), 2);
        nested.expand_all();
        let visible = nested.visible_flat_nodes();
        assert_eq!(
            visible
                .iter()
                .map(|f| (f.data.id, f.level))
                .collect::<Vec<_>>(),
            vec![("albums", 0), ("flac", 1), ("track-1", 2)]
        );
    }

    #[gpui_kit::test]
    fn cdk_tree_supports_left_right_up_down_and_rtl_keyboard_navigation(cx: &mut TestAppContext) {
        struct TreeHarness {
            control: Entity<FlatTreeControl<FlatTreeNode<&'static str>>>,
            nav: Entity<TreeNavigationState<FlatTreeNode<&'static str>>>,
            focus: FocusHandle,
        }

        impl Render for TreeHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                CdkTree::new("library-tree", self.control.clone(), |node, ctx, _, _| {
                    div()
                        .h(px(24.))
                        .child(format!("{}:{}", node.data, ctx.level))
                        .into_any_element()
                })
                .navigation(self.nav.clone())
                .track_focus(&self.focus)
                .accessibility_label("Folders")
                .node_id(|node, _| {
                    ElementId::Name(SharedString::from(format!("node-{}", node.data)))
                })
                .node_label(|node| SharedString::from(node.data))
                .w(px(240.))
            }
        }

        cx.update(gpui_kit::init);
        let (window, entity) =
            crate::test_support::open_test_window(cx, Some(size(px(300.), px(260.))), |_, cx| {
                let control = cx.new(|_| {
                    let mut c = FlatTreeControl::for_flat_nodes();
                    c.set_data_nodes(vec![
                        FlatTreeNode::new("music", 0, true),
                        FlatTreeNode::new("rock", 1, false),
                        FlatTreeNode::new("jazz", 1, false),
                        FlatTreeNode::new("podcasts", 0, false),
                    ]);
                    c
                });
                let nav = cx.new(|_| TreeNavigationState::new(false));
                let focus = cx.focus_handle();
                cx.new(|_| TreeHarness {
                    control,
                    nav,
                    focus,
                })
            });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("library-tree").role(), Some(Role::Tree));
            assert_eq!(window.find("node-music").role(), Some(Role::TreeItem));
            assert_eq!(window.find("node-music").expanded(), Some(false));
            assert!(window.try_find("node-rock").is_none());

            let focus = entity.read(cx).focus.clone();
            focus.focus(window, cx);
            window.render_frame(cx);

            // Down focuses row 0 (music); Right expands it; second Right enters first child (rock).
            window.press("down", cx);
            window.render_frame(cx);
            assert_eq!(entity.read(cx).nav.read(cx).active_index(), Some(0));

            window.press("right", cx);
            window.render_frame(cx);
            assert_eq!(window.find("node-music").expanded(), Some(true));
            assert!(window.find("node-rock").visible());

            window.press("right", cx);
            window.render_frame(cx);
            assert_eq!(entity.read(cx).nav.read(cx).active_index(), Some(1));

            // Down moves to jazz (index 2); Enter selects jazz.
            window.press("down", cx);
            window.render_frame(cx);
            assert_eq!(entity.read(cx).nav.read(cx).active_index(), Some(2));
            window.press("enter", cx);
            window.render_frame(cx);
            assert_eq!(window.find("node-jazz").selected(), Some(true));

            // Left on child jumps back to parent (music at index 0); second Left collapses music.
            window.press("left", cx);
            window.render_frame(cx);
            assert_eq!(entity.read(cx).nav.read(cx).active_index(), Some(0));
            window.press("left", cx);
            window.render_frame(cx);
            assert_eq!(window.find("node-music").expanded(), Some(false));
            assert!(window.try_find("node-rock").is_none());

            // RTL mirrors Left/Right: Left expands collapsed music.
            Direction::Rtl.set_global(cx);
            window.press("left", cx);
            window.render_frame(cx);
            assert_eq!(window.find("node-music").expanded(), Some(true));
        })
        .unwrap();
    }
}
