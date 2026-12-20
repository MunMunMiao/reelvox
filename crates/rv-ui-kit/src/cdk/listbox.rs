//! Headless Angular CDK-style listbox primitives (`CdkListbox`, `CdkOption`, `ListboxState`)
//! backed by `cdk::collections::SelectionModel` and `cdk::a11y::ListKeyManager`.

use std::rc::Rc;

use gpui_kit::base::{A11yDisabledExt as _, StyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, Entity, FocusHandle, IntoElement, KeyDownEvent, Keystroke,
    MouseButton, ParentElement, RenderOnce, Role, SharedString, StyleRefinement, Styled, Window,
    accesskit, div,
};

use super::a11y::{KeyManagerOutcome, ListItemMeta, ListKeyManager};
use super::bidi::Direction;
use super::collections::SelectionModel;

/// Metadata describing an option for keyboard navigation and typeahead.
#[derive(Clone, Debug, PartialEq, Eq)]
struct OptionMeta {
    label: SharedString,
    disabled: bool,
}

impl ListItemMeta for OptionMeta {
    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn label(&self) -> Option<&str> {
        Some(self.label.as_ref())
    }
}

/// Outcome returned by [`ListboxState::handle_key_down`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListboxKeyOutcome {
    pub handled: bool,
    pub selection_changed: bool,
    pub activated_index: Option<usize>,
}

/// Coordinates selection and keyboard traversal state for [`CdkListbox`].
pub struct ListboxState<T: Clone + PartialEq + 'static> {
    selection: SelectionModel<T>,
    key_manager: ListKeyManager,
    options: Vec<(T, OptionMeta)>,
    disabled: bool,
    orientation: accesskit::Orientation,
}

impl<T: Clone + PartialEq + std::fmt::Debug + 'static> std::fmt::Debug for ListboxState<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ListboxState")
            .field("multiple", &self.selection.is_multiple_selection())
            .field("selected_len", &self.selection.selected().len())
            .field("active_index", &self.key_manager.active_item_index())
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

impl<T: Clone + PartialEq + 'static> ListboxState<T> {
    /// Creates a new [`ListboxState`] (`multiple == false` for single-select, `true` for multi).
    pub fn new(multiple: bool, initial: Vec<T>) -> Self {
        Self {
            selection: SelectionModel::new(multiple, initial),
            key_manager: ListKeyManager::new()
                .with_vertical_orientation()
                .with_wrap(true)
                .with_home_and_end(true)
                .with_typeahead(true),
            options: Vec::new(),
            disabled: false,
            orientation: accesskit::Orientation::Vertical,
        }
    }

    /// Creates a single-selection [`ListboxState`].
    pub fn single() -> Self {
        Self::new(false, Vec::new())
    }

    /// Creates a multi-selection [`ListboxState`].
    pub fn multiple() -> Self {
        Self::new(true, Vec::new())
    }

    /// Configures keyboard orientation (`Vertical` or `Horizontal`) and wrap/RTL behavior.
    pub fn set_orientation(&mut self, orientation: accesskit::Orientation, direction: Direction) {
        self.orientation = orientation;
        match orientation {
            accesskit::Orientation::Horizontal => {
                self.key_manager.set_horizontal_orientation(direction);
            }
            accesskit::Orientation::Vertical => {
                self.key_manager.set_vertical_orientation();
            }
        }
    }

    /// Enables or disables index wrap-around on arrow navigation.
    pub fn set_wrap(&mut self, wrap: bool) {
        self.key_manager.set_wrap(wrap);
    }

    /// Enables or disables the entire listbox.
    pub fn set_disabled(&mut self, disabled: bool) {
        self.disabled = disabled;
    }

    /// Whether the entire listbox is disabled.
    pub const fn is_disabled(&self) -> bool {
        self.disabled
    }

    /// Whether multiple options can be selected simultaneously.
    pub fn is_multiple(&self) -> bool {
        self.selection.is_multiple_selection()
    }

    /// Switches single vs multi-selection mode, preserving existing selection (or first item).
    pub fn set_multiple(&mut self, multiple: bool) {
        if self.selection.is_multiple_selection() == multiple {
            return;
        }
        let prev: Vec<T> = if multiple {
            self.selection.selected().to_vec()
        } else {
            self.selection
                .selected()
                .first()
                .cloned()
                .into_iter()
                .collect()
        };
        self.selection = SelectionModel::new(multiple, prev);
    }

    /// Read-only view of the underlying [`SelectionModel`].
    pub const fn selection(&self) -> &SelectionModel<T> {
        &self.selection
    }

    /// Mutable view of the underlying [`SelectionModel`].
    pub fn selection_mut(&mut self) -> &mut SelectionModel<T> {
        &mut self.selection
    }

    /// Read-only view of the underlying [`ListKeyManager`].
    pub const fn key_manager(&self) -> &ListKeyManager {
        &self.key_manager
    }

    /// Mutable view of the underlying [`ListKeyManager`].
    pub fn key_manager_mut(&mut self) -> &mut ListKeyManager {
        &mut self.key_manager
    }

    /// Synchronizes the option values, labels, and disabled flags with rendered [`CdkOption`]s.
    pub fn sync_options(&mut self, options: Vec<(T, SharedString, bool)>) {
        self.options = options
            .into_iter()
            .map(|(value, label, disabled)| (value, OptionMeta { label, disabled }))
            .collect();
        if let Some(ix) = self.key_manager.active_item_index()
            && (ix >= self.options.len() || self.options[ix].1.disabled)
        {
            let fallback = self.first_enabled_or_selected_index();
            self.key_manager.update_active_item(fallback);
        }
    }

    fn option_metas(&self) -> Vec<OptionMeta> {
        self.options.iter().map(|(_, m)| m.clone()).collect()
    }

    fn first_enabled_or_selected_index(&self) -> Option<usize> {
        if let Some(ix) = self
            .options
            .iter()
            .position(|(val, meta)| !meta.disabled && self.selection.is_selected(val))
        {
            return Some(ix);
        }
        self.options.iter().position(|(_, meta)| !meta.disabled)
    }

    /// Currently selected values.
    pub fn selected(&self) -> &[T] {
        self.selection.selected()
    }

    /// Returns `true` if `value` is currently selected.
    pub fn is_selected(&self, value: &T) -> bool {
        self.selection.is_selected(value)
    }

    /// Index of the keyboard-active option, if any.
    pub fn active_index(&self) -> Option<usize> {
        self.key_manager.active_item_index()
    }

    /// Updates the keyboard-active index directly.
    pub fn set_active_index(&mut self, index: Option<usize>) {
        let valid = index.filter(|&ix| ix < self.options.len() && !self.options[ix].1.disabled);
        self.key_manager.update_active_item(valid);
    }

    /// Selects the option at `index` (no-op if disabled or out of bounds).
    pub fn select_index(&mut self, index: usize) -> bool {
        if self.disabled {
            return false;
        }
        let Some((value, meta)) = self.options.get(index) else {
            return false;
        };
        if meta.disabled {
            return false;
        }
        let val = value.clone();
        self.key_manager.update_active_item(Some(index));
        self.selection.select(val)
    }

    /// Toggles the option at `index` (in single mode selects; in multi mode toggles).
    pub fn toggle_index(&mut self, index: usize) -> bool {
        if self.disabled {
            return false;
        }
        let Some((value, meta)) = self.options.get(index) else {
            return false;
        };
        if meta.disabled {
            return false;
        }
        let val = value.clone();
        self.key_manager.update_active_item(Some(index));
        if self.selection.is_multiple_selection() {
            self.selection.toggle(val)
        } else {
            self.selection.select(val)
        }
    }

    /// Selects `value` if not disabled.
    pub fn select_value(&mut self, value: T) -> bool {
        if self.disabled {
            return false;
        }
        if let Some(ix) = self.options.iter().position(|(v, _)| v == &value) {
            return self.select_index(ix);
        }
        self.selection.select(value)
    }

    /// Toggles `value` if not disabled.
    pub fn toggle_value(&mut self, value: T) -> bool {
        if self.disabled {
            return false;
        }
        if let Some(ix) = self.options.iter().position(|(v, _)| v == &value) {
            return self.toggle_index(ix);
        }
        self.selection.toggle(value)
    }

    /// Clears all selected values.
    pub fn clear(&mut self) -> bool {
        if self.disabled {
            return false;
        }
        self.selection.clear()
    }

    /// Selects every enabled option when `multiple == true`.
    pub fn select_all(&mut self) -> bool {
        if self.disabled || !self.selection.is_multiple_selection() {
            return false;
        }
        let all: Vec<T> = self
            .options
            .iter()
            .filter(|(_, meta)| !meta.disabled)
            .map(|(v, _)| v.clone())
            .collect();
        self.selection.set_selection(all)
    }

    /// Processes a GPUI keystroke against this listbox's options and selection model.
    pub fn handle_key_down(
        &mut self,
        keystroke: &Keystroke,
        window: &Window,
        cx: &App,
    ) -> ListboxKeyOutcome {
        if self.disabled || self.options.is_empty() {
            return ListboxKeyOutcome::default();
        }
        self.key_manager.set_direction(Direction::global(cx));
        let metas = self.option_metas();

        if self.key_manager.active_item_index().is_none() {
            let initial = self.first_enabled_or_selected_index();
            self.key_manager.update_active_item(initial);
        }

        if self.selection.is_multiple_selection()
            && (keystroke.modifiers.control || keystroke.modifiers.platform)
            && !keystroke.modifiers.alt
            && keystroke.key == "a"
        {
            let changed = self.select_all();
            return ListboxKeyOutcome {
                handled: true,
                selection_changed: changed,
                activated_index: self.key_manager.active_item_index(),
            };
        }

        let outcome = self
            .key_manager
            .on_keydown_in_window(keystroke, &metas, window, cx);
        match outcome {
            KeyManagerOutcome::Activated(ix) => {
                // Single-selection ARIA listbox optionally follows focus on arrow navigation?
                // Keep CDK standard: navigation moves active option; Enter/Space commits selection.
                ListboxKeyOutcome {
                    handled: true,
                    selection_changed: false,
                    activated_index: Some(ix),
                }
            }
            KeyManagerOutcome::Consumed => ListboxKeyOutcome {
                handled: true,
                selection_changed: false,
                activated_index: self.key_manager.active_item_index(),
            },
            KeyManagerOutcome::NotHandled => {
                let is_activate = matches!(keystroke.key.as_str(), "enter" | "space" | " ")
                    && !keystroke.modifiers.control
                    && !keystroke.modifiers.alt
                    && !keystroke.modifiers.platform;
                if is_activate && let Some(ix) = self.key_manager.active_item_index() {
                    let changed = self.toggle_index(ix);
                    return ListboxKeyOutcome {
                        handled: true,
                        selection_changed: changed,
                        activated_index: Some(ix),
                    };
                }
                ListboxKeyOutcome::default()
            }
        }
    }
}

/// One headless option inside [`CdkListbox`], exposing `Role::ListBoxOption` and `aria-selected`.
pub struct CdkOption<T: Clone + PartialEq + 'static> {
    id: ElementId,
    value: T,
    label: SharedString,
    typeahead_label: Option<SharedString>,
    aria_label: Option<SharedString>,
    disabled: bool,
    focus_handle: Option<FocusHandle>,
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl<T: Clone + PartialEq + std::fmt::Debug + 'static> std::fmt::Debug for CdkOption<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdkOption")
            .field("id", &self.id)
            .field("value", &self.value)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

impl<T: Clone + PartialEq + 'static> CdkOption<T> {
    /// Creates a listbox option with `id`, domain `value`, and accessible/typeahead `label`.
    pub fn new(id: impl Into<ElementId>, value: T, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            value,
            label: label.into(),
            typeahead_label: None,
            aria_label: None,
            disabled: false,
            focus_handle: None,
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }

    /// Marks this option disabled so pointer and keyboard navigation skip it.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Sets an explicit label used by keyboard typeahead matching.
    pub fn typeahead_label(mut self, label: impl Into<SharedString>) -> Self {
        self.typeahead_label = Some(label.into());
        self
    }

    /// Overrides the AccessKit label (defaults to `label`).
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    /// Attaches an optional focus handle (used when roving focus is preferred).
    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus_handle = Some(handle.clone());
        self
    }

    fn effective_typeahead_label(&self) -> SharedString {
        self.typeahead_label
            .clone()
            .unwrap_or_else(|| self.label.clone())
    }
}

impl<T: Clone + PartialEq + 'static> Styled for CdkOption<T> {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl<T: Clone + PartialEq + 'static> ParentElement for CdkOption<T> {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

type SelectionChangeHandler<T> = Rc<dyn Fn(&[T], &mut Window, &mut App)>;

/// Headless WAI-ARIA listbox container (`Role::ListBox`) managing [`CdkOption`]s via
/// [`ListboxState<T>`] (`SelectionModel<T>` + `ListKeyManager`).
#[derive(IntoElement)]
pub struct CdkListbox<T: Clone + PartialEq + 'static> {
    id: ElementId,
    state: Option<Entity<ListboxState<T>>>,
    multiple: bool,
    disabled: bool,
    orientation: accesskit::Orientation,
    wrap: bool,
    aria_label: Option<SharedString>,
    focus_handle: Option<FocusHandle>,
    options: Vec<CdkOption<T>>,
    on_selection_change: Option<SelectionChangeHandler<T>>,
    style: StyleRefinement,
}

impl<T: Clone + PartialEq + std::fmt::Debug + 'static> std::fmt::Debug for CdkListbox<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdkListbox")
            .field("id", &self.id)
            .field("multiple", &self.multiple)
            .field("disabled", &self.disabled)
            .field("options", &self.options.len())
            .finish_non_exhaustive()
    }
}

impl<T: Clone + PartialEq + 'static> CdkListbox<T> {
    /// Creates a headless listbox identified by `id`.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            state: None,
            multiple: false,
            disabled: false,
            orientation: accesskit::Orientation::Vertical,
            wrap: true,
            aria_label: None,
            focus_handle: None,
            options: Vec::new(),
            on_selection_change: None,
            style: StyleRefinement::default(),
        }
    }

    /// Connects an external [`ListboxState`] entity.
    pub fn state(mut self, state: Entity<ListboxState<T>>) -> Self {
        self.state = Some(state);
        self
    }

    /// Sets multi-select mode when using internal keyed state.
    pub fn multiple(mut self, multiple: bool) -> Self {
        self.multiple = multiple;
        self
    }

    /// Disables the entire listbox.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Sets listbox orientation (`Vertical` by default).
    pub fn orientation(mut self, orientation: accesskit::Orientation) -> Self {
        self.orientation = orientation;
        self
    }

    /// Enables or disables arrow wrap-around.
    pub fn wrap(mut self, wrap: bool) -> Self {
        self.wrap = wrap;
        self
    }

    /// Sets the accessible label for the listbox root.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    /// Binds a caller-owned focus handle to the listbox root.
    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus_handle = Some(handle.clone());
        self
    }

    /// Appends one [`CdkOption`].
    pub fn option(mut self, option: CdkOption<T>) -> Self {
        self.options.push(option);
        self
    }

    /// Appends multiple [`CdkOption`]s.
    pub fn options(mut self, options: impl IntoIterator<Item = CdkOption<T>>) -> Self {
        self.options.extend(options);
        self
    }

    /// Invoked whenever selection changes via pointer click or keyboard activation.
    pub fn on_selection_change(
        mut self,
        handler: impl Fn(&[T], &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_selection_change = Some(Rc::new(handler));
        self
    }
}

impl<T: Clone + PartialEq + 'static> Styled for CdkListbox<T> {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl<T: Clone + PartialEq + 'static> RenderOnce for CdkListbox<T> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let has_external_state = self.state.is_some();
        let state = self.state.unwrap_or_else(|| {
            let multiple = self.multiple;
            window
                .use_keyed_state((self.id.clone(), "cdk-listbox-state"), cx, |_, _| {
                    ListboxState::new(multiple, Vec::new())
                })
                .clone()
        });

        let root_focus = self.focus_handle.unwrap_or_else(|| {
            window
                .use_keyed_state((self.id.clone(), "cdk-listbox-focus"), cx, |_, cx| {
                    cx.focus_handle()
                })
                .read(cx)
                .clone()
        });

        let direction = Direction::global(cx);
        let synced_options: Vec<(T, SharedString, bool)> = self
            .options
            .iter()
            .map(|opt| {
                (
                    opt.value.clone(),
                    opt.effective_typeahead_label(),
                    opt.disabled,
                )
            })
            .collect();
        let orientation = self.orientation;
        let wrap = self.wrap;
        let prop_disabled = self.disabled;
        let prop_multiple = self.multiple;
        state.update(cx, |s, _| {
            if !has_external_state {
                s.set_multiple(prop_multiple);
                s.set_disabled(prop_disabled);
            } else if prop_disabled {
                s.set_disabled(true);
            }
            s.set_orientation(orientation, direction);
            s.set_wrap(wrap);
            s.sync_options(synced_options);
        });

        let (list_disabled, is_multiple, active_ix) = {
            let s = state.read(cx);
            (s.is_disabled(), s.is_multiple(), s.active_index())
        };
        let total = self.options.len();
        let parent_view = window.current_view();

        let state_for_key = state.clone();
        let on_change_key = self.on_selection_change.clone();

        let mut root = div()
            .id(self.id)
            .test_support()
            .track_focus(&root_focus.clone().tab_stop(!list_disabled))
            .role(Role::ListBox)
            .aria_orientation(self.orientation)
            .when_some(self.aria_label, |el, label| el.aria_label(label))
            .a11y_synthetic_children(move |builder| {
                if is_multiple {
                    builder.parent_node().set_multiselectable();
                } else {
                    builder.parent_node().clear_multiselectable();
                }
            })
            .when(!list_disabled, |el| {
                el.on_key_down(move |ev: &KeyDownEvent, window, cx| {
                    if ev.is_held {
                        return;
                    }
                    let outcome = state_for_key
                        .update(cx, |s, cx| s.handle_key_down(&ev.keystroke, window, cx));
                    if outcome.handled {
                        if outcome.selection_changed
                            && let Some(cb) = &on_change_key
                        {
                            let selected = state_for_key.read(cx).selected().to_vec();
                            cb(&selected, window, cx);
                        }
                        cx.notify(parent_view);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                })
            });

        for (ix, opt) in self.options.into_iter().enumerate() {
            let opt_disabled = list_disabled || opt.disabled;
            let is_selected = state.read(cx).is_selected(&opt.value);
            let is_active = !opt_disabled && active_ix == Some(ix);
            let aria_label = opt.aria_label.unwrap_or_else(|| opt.label.clone());
            let state_click = state.clone();
            let on_change_click = self.on_selection_change.clone();
            let focus_for_click = root_focus.clone();

            let option_el = div()
                .id(opt.id)
                .test_support()
                .when_some(opt.focus_handle, |el, h| el.track_focus(&h))
                .role(Role::ListBoxOption)
                .aria_label(aria_label)
                .aria_selected(is_selected)
                .aria_position_in_set(ix + 1)
                .aria_size_of_set(total)
                .when(is_active, |el| el.aria_active_descendant())
                .when(!opt_disabled, |el| {
                    el.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        if !focus_for_click.is_focused(window) {
                            window.focus(&focus_for_click, cx);
                        }
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(move |_, window, cx| {
                        let changed = state_click.update(cx, |s, _| s.toggle_index(ix));
                        if changed && let Some(cb) = &on_change_click {
                            let selected = state_click.read(cx).selected().to_vec();
                            cb(&selected, window, cx);
                        }
                        cx.notify(parent_view);
                    })
                })
                .refine_style(&opt.style)
                .children(opt.children)
                .a11y_disabled(opt_disabled);

            root = root.child(option_el);
        }

        root.refine_style(&self.style).a11y_disabled(list_disabled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, px, size};

    #[test]
    fn listbox_state_handles_single_and_multiple_selection_plus_disabled_skip() {
        let mut lb = ListboxState::new(false, vec!["alpha"]);
        lb.sync_options(vec![
            ("alpha", "Alpha".into(), false),
            ("beta", "Beta".into(), true),
            ("gamma", "Gamma".into(), false),
        ]);
        assert_eq!(lb.selected(), &["alpha"]);
        assert!(!lb.select_index(1));
        assert_eq!(lb.selected(), &["alpha"]);
        assert!(lb.select_index(2));
        assert_eq!(lb.selected(), &["gamma"]);

        lb.set_multiple(true);
        assert!(lb.toggle_index(0));
        assert_eq!(lb.selected(), &["gamma", "alpha"]);
        assert!(lb.toggle_index(2));
        assert_eq!(lb.selected(), &["alpha"]);
        assert!(lb.select_all());
        assert_eq!(lb.selected(), &["alpha", "gamma"]);
    }

    #[gpui_kit::test]
    fn cdk_listbox_keyboard_skips_disabled_options_and_toggles_selection(cx: &mut TestAppContext) {
        struct ListboxHarness {
            state: Entity<ListboxState<&'static str>>,
            focus: FocusHandle,
        }
        impl Render for ListboxHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                CdkListbox::new("fruits-listbox")
                    .state(self.state.clone())
                    .track_focus(&self.focus)
                    .accessibility_label("Fruits")
                    .w(px(220.))
                    .option(CdkOption::new("opt-apple", "apple", "Apple").child("Apple"))
                    .option(
                        CdkOption::new("opt-banana", "banana", "Banana")
                            .disabled(true)
                            .child("Banana"),
                    )
                    .option(CdkOption::new("opt-cherry", "cherry", "Cherry").child("Cherry"))
            }
        }

        cx.update(gpui_kit::init);
        let (window, entity) =
            crate::test_support::open_test_window(cx, Some(size(px(300.), px(260.))), |_, cx| {
                let state = cx.new(|_| ListboxState::multiple());
                let focus = cx.focus_handle();
                cx.new(|_| ListboxHarness { state, focus })
            });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("fruits-listbox").role(), Some(Role::ListBox));
            assert_eq!(window.find("opt-apple").role(), Some(Role::ListBoxOption));
            assert_eq!(window.find("opt-banana").disabled(), Some(true));

            // Focus listbox root; ArrowDown initializes active to 0 (apple), next Down skips 1 (banana) -> 2 (cherry).
            let focus = entity.read(cx).focus.clone();
            focus.focus(window, cx);
            window.render_frame(cx);
            assert_eq!(window.find("fruits-listbox").focused(), Some(true));

            window.press("down", cx);
            window.render_frame(cx);
            assert_eq!(entity.read(cx).state.read(cx).active_index(), Some(2));

            // Space selects cherry.
            window.press("space", cx);
            window.render_frame(cx);
            assert_eq!(window.find("opt-cherry").selected(), Some(true));
            assert_eq!(entity.read(cx).state.read(cx).selected(), &["cherry"]);

            // Clicking disabled banana does nothing; clicking apple adds apple in multi-select mode.
            window.click("opt-banana", cx);
            window.render_frame(cx);
            assert_eq!(window.find("opt-banana").selected(), Some(false));

            window.click("opt-apple", cx);
            window.render_frame(cx);
            assert_eq!(window.find("opt-apple").selected(), Some(true));
            assert_eq!(
                entity.read(cx).state.read(cx).selected(),
                &["cherry", "apple"]
            );
        })
        .unwrap();
    }
}
