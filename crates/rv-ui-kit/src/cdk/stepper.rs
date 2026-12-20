//! Headless Angular CDK-style stepper primitives (`CdkStepper`, `CdkStep`, `StepperState`)
//! supporting horizontal/vertical orientation, linear/non-linear gating, and validation hooks.

use std::rc::Rc;

use gpui_kit::base::{
    A11yDisabledExt as _, LogicalStyledExt as _, StyledExt as _, TestSupportExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, Entity, FocusHandle, IntoElement, KeyDownEvent, MouseButton,
    ParentElement, RenderOnce, Role, SharedString, StyleRefinement, Styled, Window, accesskit, div,
};

use super::a11y::{KeyManagerOutcome, ListItemMeta, ListKeyManager};
use super::bidi::Direction;

/// Layout and keyboard-navigation orientation for [`CdkStepper`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum StepOrientation {
    #[default]
    Horizontal,
    Vertical,
}

impl StepOrientation {
    /// Converts into AccessKit orientation.
    pub const fn to_accesskit(self) -> accesskit::Orientation {
        match self {
            Self::Horizontal => accesskit::Orientation::Horizontal,
            Self::Vertical => accesskit::Orientation::Vertical,
        }
    }
}

/// Event emitted when [`StepperState`] switches the active step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepSelectionEvent {
    pub previously_selected_index: usize,
    pub selected_index: usize,
}

type StepValidator = Rc<dyn Fn() -> bool>;
type StepSelectionCallback = Rc<dyn Fn(StepSelectionEvent, &mut Window, &mut App)>;

#[derive(Clone)]
struct StepRecord {
    id: ElementId,
    label: SharedString,
    optional: bool,
    editable: bool,
    completed: bool,
    interacted: bool,
    has_error: bool,
    disabled: bool,
    validator: Option<StepValidator>,
}

impl ListItemMeta for StepRecord {
    fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn label(&self) -> Option<&str> {
        Some(self.label.as_ref())
    }
}

/// Descriptor for syncing step metadata into [`StepperState::sync_steps`].
#[derive(Clone)]
pub struct StepSyncInput {
    pub id: ElementId,
    pub label: SharedString,
    pub optional: bool,
    pub editable: bool,
    pub completed: Option<bool>,
    pub has_error: Option<bool>,
    pub disabled: bool,
    pub validator: Option<StepValidator>,
}

impl std::fmt::Debug for StepSyncInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StepSyncInput")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("optional", &self.optional)
            .field("editable", &self.editable)
            .field("completed", &self.completed)
            .field("has_error", &self.has_error)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

/// Manages active step index, linear vs non-linear gating, and per-step validation/completion.
pub struct StepperState {
    selected_index: usize,
    linear: bool,
    orientation: StepOrientation,
    steps: Vec<StepRecord>,
    key_manager: ListKeyManager,
}

impl std::fmt::Debug for StepperState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StepperState")
            .field("selected_index", &self.selected_index)
            .field("linear", &self.linear)
            .field("orientation", &self.orientation)
            .field("steps", &self.steps.len())
            .finish()
    }
}

impl Default for StepperState {
    fn default() -> Self {
        Self::new(false)
    }
}

impl StepperState {
    /// Creates a new [`StepperState`] (`linear == true` gates forward steps on completion/validation).
    pub fn new(linear: bool) -> Self {
        Self {
            selected_index: 0,
            linear,
            orientation: StepOrientation::Horizontal,
            steps: Vec::new(),
            key_manager: ListKeyManager::new()
                .with_horizontal_orientation(Direction::Ltr)
                .with_home_and_end(true)
                .with_wrap(true)
                .with_typeahead(false),
        }
    }

    /// Builder-style orientation setter.
    pub fn orientation(mut self, orientation: StepOrientation) -> Self {
        self.set_orientation(orientation);
        self
    }

    /// Updates stepper orientation.
    pub fn set_orientation(&mut self, orientation: StepOrientation) {
        self.orientation = orientation;
    }

    /// Current orientation.
    pub const fn current_orientation(&self) -> StepOrientation {
        self.orientation
    }

    /// Whether linear mode is active.
    pub const fn is_linear(&self) -> bool {
        self.linear
    }

    /// Enables or disables linear step gating.
    pub fn set_linear(&mut self, linear: bool) {
        self.linear = linear;
    }

    /// Currently active step index.
    pub const fn selected_index(&self) -> usize {
        self.selected_index
    }

    /// Number of synced steps.
    pub fn step_count(&self) -> usize {
        self.steps.len()
    }

    /// Synchronizes step metadata while preserving runtime `completed`/`interacted`/`has_error` flags
    /// for existing step IDs unless explicitly overridden.
    pub fn sync_steps(&mut self, inputs: Vec<StepSyncInput>) {
        let mut next = Vec::with_capacity(inputs.len());
        for input in inputs {
            let prev = self.steps.iter().find(|s| s.id == input.id);
            next.push(StepRecord {
                id: input.id,
                label: input.label,
                optional: input.optional,
                editable: input.editable,
                completed: input
                    .completed
                    .unwrap_or_else(|| prev.is_some_and(|p| p.completed)),
                interacted: prev.is_some_and(|p| p.interacted),
                has_error: input
                    .has_error
                    .unwrap_or_else(|| prev.is_some_and(|p| p.has_error)),
                disabled: input.disabled,
                validator: input.validator,
            });
        }
        self.steps = next;
        if self.steps.is_empty() {
            self.selected_index = 0;
        } else if self.selected_index >= self.steps.len() {
            self.selected_index = self.steps.len() - 1;
        }
        if self.key_manager.active_item_index().is_none() && !self.steps.is_empty() {
            self.key_manager
                .update_active_item(Some(self.selected_index));
        }
    }

    /// Returns whether step `index` has been completed.
    pub fn is_completed(&self, index: usize) -> bool {
        self.steps.get(index).is_some_and(|s| s.completed)
    }

    /// Explicitly sets completion state for `index`.
    pub fn set_completed(&mut self, index: usize, completed: bool) {
        if let Some(step) = self.steps.get_mut(index) {
            step.completed = completed;
            if completed {
                step.has_error = false;
            }
        }
    }

    /// Returns whether step `index` has a validation error.
    pub fn has_error(&self, index: usize) -> bool {
        self.steps.get(index).is_some_and(|s| s.has_error)
    }

    /// Explicitly marks validation error state for `index`.
    pub fn set_error(&mut self, index: usize, has_error: bool) {
        if let Some(step) = self.steps.get_mut(index) {
            step.has_error = has_error;
        }
    }

    /// Returns whether step `index` has been interacted with (e.g. attempted advance).
    pub fn is_interacted(&self, index: usize) -> bool {
        self.steps.get(index).is_some_and(|s| s.interacted)
    }

    /// Runs step `index`'s validation hook (if any) and updates `completed`/`has_error` accordingly.
    /// Steps without a validator hook return `!step.has_error && (step.completed || step.optional || !self.linear)`.
    pub fn validate_step(&mut self, index: usize) -> bool {
        let Some(step) = self.steps.get_mut(index) else {
            return false;
        };
        step.interacted = true;
        if let Some(validator) = &step.validator {
            let ok = validator();
            step.has_error = !ok;
            step.completed = ok;
            ok
        } else {
            !step.has_error && (step.completed || step.optional)
        }
    }

    /// Non-mutating check of whether `target_index` is currently selectable.
    pub fn can_select(&self, target_index: usize) -> bool {
        let Some(target) = self.steps.get(target_index) else {
            return false;
        };
        if target.disabled {
            return false;
        }
        if target_index == self.selected_index {
            return true;
        }
        if target_index < self.selected_index {
            return target.editable;
        }
        if !self.linear {
            return true;
        }
        for ix in self.selected_index..target_index {
            let step = &self.steps[ix];
            if step.optional || step.completed {
                continue;
            }
            if ix == self.selected_index
                && let Some(validator) = &step.validator
                && validator()
            {
                continue;
            }
            return false;
        }
        true
    }

    /// Attempts to switch to `target_index`, enforcing linear gating, `editable` guards, and
    /// validation hooks. Returns `Some(StepSelectionEvent)` when the active step changed.
    pub fn select(&mut self, target_index: usize) -> Option<StepSelectionEvent> {
        let target = self.steps.get(target_index)?;
        if target.disabled || target_index == self.selected_index {
            return None;
        }
        if target_index < self.selected_index {
            if !target.editable {
                return None;
            }
            let prev = self.selected_index;
            self.selected_index = target_index;
            self.key_manager.update_active_item(Some(target_index));
            return Some(StepSelectionEvent {
                previously_selected_index: prev,
                selected_index: target_index,
            });
        }

        if self.linear {
            for ix in self.selected_index..target_index {
                let step = &self.steps[ix];
                if step.optional || step.completed {
                    continue;
                }
                if ix == self.selected_index && self.validate_step(ix) {
                    continue;
                }
                if let Some(cur) = self.steps.get_mut(ix) {
                    cur.interacted = true;
                    if cur.validator.is_some() {
                        cur.has_error = true;
                    }
                }
                return None;
            }
        } else if let Some(cur) = self.steps.get_mut(self.selected_index) {
            cur.interacted = true;
            if let Some(validator) = &cur.validator {
                let ok = validator();
                cur.has_error = !ok;
                cur.completed = ok;
            }
        }

        let prev = self.selected_index;
        self.selected_index = target_index;
        self.key_manager.update_active_item(Some(target_index));
        Some(StepSelectionEvent {
            previously_selected_index: prev,
            selected_index: target_index,
        })
    }

    /// Advances to the next enabled step if gating/validation permits.
    #[expect(
        clippy::should_implement_trait,
        reason = "Matches Angular CdkStepper::next/previous navigation API"
    )]
    pub fn next(&mut self) -> Option<StepSelectionEvent> {
        let target =
            ((self.selected_index + 1)..self.steps.len()).find(|&ix| !self.steps[ix].disabled)?;
        self.select(target)
    }

    /// Moves back to the previous enabled editable step.
    pub fn previous(&mut self) -> Option<StepSelectionEvent> {
        let target = (0..self.selected_index)
            .rev()
            .find(|&ix| !self.steps[ix].disabled && self.steps[ix].editable)?;
        self.select(target)
    }

    /// Resets completion, error, and interaction flags across all steps and returns to step 0.
    pub fn reset(&mut self) {
        for step in &mut self.steps {
            step.completed = false;
            step.interacted = false;
            step.has_error = false;
        }
        self.selected_index = self.steps.iter().position(|s| !s.disabled).unwrap_or(0);
        self.key_manager
            .update_active_item((!self.steps.is_empty()).then_some(self.selected_index));
    }

    /// Active header focus index maintained for roving keyboard navigation.
    pub fn focused_step_index(&self) -> Option<usize> {
        self.key_manager.active_item_index()
    }

    /// Updates the focused step header index without changing selection.
    pub fn set_focused_step_index(&mut self, index: Option<usize>) {
        let valid = index.filter(|&ix| ix < self.steps.len() && !self.steps[ix].disabled);
        self.key_manager.update_active_item(valid);
    }

    /// Handles `Arrow*`/`Home`/`End` header traversal according to `orientation` and `direction`.
    pub fn move_focus_by_key(
        &mut self,
        keystroke: &gpui_kit::Keystroke,
        direction: Direction,
        window: &Window,
        cx: &App,
    ) -> Option<usize> {
        if self.steps.is_empty() {
            return None;
        }
        match self.orientation {
            StepOrientation::Horizontal => {
                self.key_manager.set_horizontal_orientation(direction);
            }
            StepOrientation::Vertical => {
                self.key_manager.set_vertical_orientation();
            }
        }
        if self.key_manager.active_item_index().is_none() {
            self.key_manager
                .update_active_item(Some(self.selected_index));
        }
        match self
            .key_manager
            .on_keydown_in_window(keystroke, &self.steps, window, cx)
        {
            KeyManagerOutcome::Activated(ix) => Some(ix),
            _ => None,
        }
    }
}

/// One step definition inside [`CdkStepper`].
pub struct CdkStep {
    id: ElementId,
    label: SharedString,
    aria_label: Option<SharedString>,
    optional: bool,
    editable: bool,
    completed: Option<bool>,
    has_error: Option<bool>,
    disabled: bool,
    validator: Option<StepValidator>,
    focus_handle: Option<FocusHandle>,
    header: Option<AnyElement>,
    content: Option<AnyElement>,
    header_style: StyleRefinement,
    content_style: StyleRefinement,
}

impl std::fmt::Debug for CdkStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdkStep")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("optional", &self.optional)
            .field("editable", &self.editable)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

impl CdkStep {
    /// Creates a step with a header `id` and accessible `label`.
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            aria_label: None,
            optional: false,
            editable: true,
            completed: None,
            has_error: None,
            disabled: false,
            validator: None,
            focus_handle: None,
            header: None,
            content: None,
            header_style: StyleRefinement::default(),
            content_style: StyleRefinement::default(),
        }
    }

    /// Overrides the accessible label (defaults to `label`).
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    /// Marks this step optional so linear mode allows skipping past it.
    pub fn optional(mut self, optional: bool) -> Self {
        self.optional = optional;
        self
    }

    /// Controls whether the user may navigate back to this step once passed (defaults to `true`).
    pub fn editable(mut self, editable: bool) -> Self {
        self.editable = editable;
        self
    }

    /// Explicitly overrides completion status for this step.
    pub fn completed(mut self, completed: bool) -> Self {
        self.completed = Some(completed);
        self
    }

    /// Explicitly overrides validation error status for this step.
    pub fn has_error(mut self, has_error: bool) -> Self {
        self.has_error = Some(has_error);
        self
    }

    /// Disables pointer and keyboard focus/selection for this step.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Validation predicate checked when leaving this step forward in linear mode.
    pub fn validator(mut self, validator: impl Fn() -> bool + 'static) -> Self {
        self.validator = Some(Rc::new(validator));
        self
    }

    /// Binds a caller-owned focus handle for this step's `Role::Tab` header.
    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.focus_handle = Some(handle.clone());
        self
    }

    /// Sets custom headless header element inside the `Role::Tab` trigger.
    pub fn header(mut self, header: impl IntoElement) -> Self {
        self.header = Some(header.into_any_element());
        self
    }

    /// Sets panel content rendered when this step is active.
    pub fn content(mut self, content: impl IntoElement) -> Self {
        self.content = Some(content.into_any_element());
        self
    }

    /// Refines styles on the step header tab.
    pub fn header_style(mut self, style: StyleRefinement) -> Self {
        self.header_style.refine(&style);
        self
    }

    /// Refines styles on the active step panel.
    pub fn content_style(mut self, style: StyleRefinement) -> Self {
        self.content_style.refine(&style);
        self
    }
}

/// Headless WAI-ARIA multi-step wizard container (`Role::TabList` / `Role::Tab` + `Role::TabPanel`)
/// backed by [`StepperState`].
#[derive(IntoElement)]
pub struct CdkStepper {
    id: ElementId,
    state: Option<Entity<StepperState>>,
    linear: bool,
    orientation: StepOrientation,
    aria_label: Option<SharedString>,
    steps: Vec<CdkStep>,
    on_selection_change: Option<StepSelectionCallback>,
    header_list_style: StyleRefinement,
    style: StyleRefinement,
}

impl std::fmt::Debug for CdkStepper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdkStepper")
            .field("id", &self.id)
            .field("linear", &self.linear)
            .field("orientation", &self.orientation)
            .field("steps", &self.steps.len())
            .finish_non_exhaustive()
    }
}

impl CdkStepper {
    /// Creates a headless [`CdkStepper`] identified by `id`.
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            state: None,
            linear: false,
            orientation: StepOrientation::Horizontal,
            aria_label: None,
            steps: Vec::new(),
            on_selection_change: None,
            header_list_style: StyleRefinement::default(),
            style: StyleRefinement::default(),
        }
    }

    /// Connects an external [`StepperState`] entity.
    pub fn state(mut self, state: Entity<StepperState>) -> Self {
        self.state = Some(state);
        self
    }

    /// Enables linear gating when using internal keyed state.
    pub fn linear(mut self, linear: bool) -> Self {
        self.linear = linear;
        self
    }

    /// Sets [`StepOrientation`] (`Horizontal` or `Vertical`).
    pub fn orientation(mut self, orientation: StepOrientation) -> Self {
        self.orientation = orientation;
        self
    }

    /// Sets accessible label on the step `TabList`.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    /// Appends a [`CdkStep`].
    pub fn step(mut self, step: CdkStep) -> Self {
        self.steps.push(step);
        self
    }

    /// Appends multiple [`CdkStep`]s.
    pub fn steps(mut self, steps: impl IntoIterator<Item = CdkStep>) -> Self {
        self.steps.extend(steps);
        self
    }

    /// Callback fired whenever the selected step index changes.
    pub fn on_selection_change(
        mut self,
        handler: impl Fn(StepSelectionEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_selection_change = Some(Rc::new(handler));
        self
    }

    /// Refines styles on the `Role::TabList` header container.
    pub fn header_list_style(mut self, style: StyleRefinement) -> Self {
        self.header_list_style.refine(&style);
        self
    }
}

impl Styled for CdkStepper {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for CdkStepper {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let has_external_state = self.state.is_some();
        let state = self.state.unwrap_or_else(|| {
            let linear = self.linear;
            let orientation = self.orientation;
            window
                .use_keyed_state((self.id.clone(), "cdk-stepper-state"), cx, |_, _| {
                    StepperState::new(linear).orientation(orientation)
                })
                .clone()
        });

        let sync_inputs: Vec<StepSyncInput> = self
            .steps
            .iter()
            .map(|step| StepSyncInput {
                id: step.id.clone(),
                label: step.label.clone(),
                optional: step.optional,
                editable: step.editable,
                completed: step.completed,
                has_error: step.has_error,
                disabled: step.disabled,
                validator: step.validator.clone(),
            })
            .collect();

        let orientation = self.orientation;
        let linear = self.linear;
        state.update(cx, |s, _| {
            if !has_external_state {
                s.set_linear(linear);
                s.set_orientation(orientation);
            }
            s.sync_steps(sync_inputs);
        });

        let focus_handles: Vec<FocusHandle> = window
            .use_keyed_state((self.id.clone(), "cdk-stepper-focuses"), cx, |_, _| {
                Vec::<FocusHandle>::new()
            })
            .update(cx, |handles, cx| {
                while handles.len() < self.steps.len() {
                    handles.push(cx.focus_handle());
                }
                handles.truncate(self.steps.len());
                self.steps
                    .iter()
                    .enumerate()
                    .map(|(ix, step)| {
                        step.focus_handle
                            .clone()
                            .unwrap_or_else(|| handles[ix].clone())
                    })
                    .collect()
            });

        let selected_ix = state.read(cx).selected_index();
        let total = self.steps.len();
        let roving_stop = focus_handles
            .iter()
            .enumerate()
            .position(|(ix, h)| !self.steps[ix].disabled && h.is_focused(window))
            .or_else(|| {
                (selected_ix < total && !self.steps[selected_ix].disabled).then_some(selected_ix)
            })
            .or_else(|| self.steps.iter().position(|s| !s.disabled));

        let parent_view = window.current_view();
        let direction = Direction::global(cx);
        let state_key = state.clone();
        let handles_key = focus_handles.clone();
        let on_change_key = self.on_selection_change.clone();

        let mut header_list = div()
            .id((self.id.clone(), "tablist"))
            .test_support()
            .role(Role::TabList)
            .aria_orientation(self.orientation.to_accesskit())
            .when_some(self.aria_label, |el, label| el.aria_label(label))
            .when(self.orientation == StepOrientation::Horizontal, |el| {
                el.flex_row_dir(cx)
            })
            .when(self.orientation == StepOrientation::Vertical, |el| {
                el.flex().flex_col()
            })
            .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                if ev.is_held {
                    return;
                }
                let Some(focused_ix) = handles_key.iter().position(|h| h.is_focused(window)) else {
                    return;
                };
                if matches!(ev.keystroke.key.as_str(), "enter" | "space" | " ")
                    && !ev.keystroke.modifiers.modified()
                {
                    let event_opt = state_key.update(cx, |s, _| s.select(focused_ix));
                    if let (Some(event), Some(cb)) = (event_opt, &on_change_key) {
                        cb(event, window, cx);
                    }
                    cx.notify(parent_view);
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                let next_ix = state_key.update(cx, |s, cx| {
                    s.set_focused_step_index(Some(focused_ix));
                    s.move_focus_by_key(&ev.keystroke, direction, window, cx)
                });
                if let Some(next_ix) = next_ix
                    && let Some(target_handle) = handles_key.get(next_ix)
                {
                    target_handle.focus(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            })
            .refine_style(&self.header_list_style);

        let mut active_panel: Option<AnyElement> = None;

        for (ix, mut step) in self.steps.into_iter().enumerate() {
            let is_selected = ix == selected_ix;
            let disabled = step.disabled;
            let focus = focus_handles[ix].clone();
            let is_stop = !disabled && roving_stop == Some(ix);
            let aria_label = step.aria_label.unwrap_or_else(|| step.label.clone());
            let state_click = state.clone();
            let on_change_click = self.on_selection_change.clone();
            let focus_click = focus.clone();

            let header_body = step
                .header
                .take()
                .unwrap_or_else(|| div().child(step.label.clone()).into_any_element());

            let tab = div()
                .id(step.id.clone())
                .test_support()
                .track_focus(&focus.tab_stop(is_stop))
                .role(Role::Tab)
                .aria_label(aria_label)
                .aria_selected(is_selected)
                .aria_position_in_set(ix + 1)
                .aria_size_of_set(total)
                .when(!disabled, |el| {
                    el.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        focus_click.focus(window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(move |_, window, cx| {
                        let event_opt = state_click.update(cx, |s, _| s.select(ix));
                        if let (Some(event), Some(cb)) = (event_opt, &on_change_click) {
                            cb(event, window, cx);
                        }
                        cx.notify(parent_view);
                    })
                })
                .refine_style(&step.header_style)
                .child(header_body)
                .a11y_disabled(disabled);

            header_list = header_list.child(tab);

            if is_selected {
                active_panel = Some(
                    div()
                        .id((step.id, "panel"))
                        .test_support()
                        .role(Role::TabPanel)
                        .refine_style(&step.content_style)
                        .children(step.content.take())
                        .into_any_element(),
                );
            }
        }

        div()
            .id(self.id)
            .test_support()
            .refine_style(&self.style)
            .child(header_list)
            .children(active_panel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, px, size};
    use std::cell::Cell;

    #[test]
    fn linear_gating_validation_hook_optional_and_non_editable_steps() {
        let valid_flag = Rc::new(Cell::new(false));
        let valid_hook = Rc::clone(&valid_flag);

        let mut stepper = StepperState::new(true);
        stepper.sync_steps(vec![
            StepSyncInput {
                id: "s0".into(),
                label: "Account".into(),
                optional: false,
                editable: false,
                completed: None,
                has_error: None,
                disabled: false,
                validator: Some(Rc::new(move || valid_hook.get())),
            },
            StepSyncInput {
                id: "s1".into(),
                label: "Optional Bio".into(),
                optional: true,
                editable: true,
                completed: None,
                has_error: None,
                disabled: false,
                validator: None,
            },
            StepSyncInput {
                id: "s2".into(),
                label: "Confirm".into(),
                optional: false,
                editable: true,
                completed: None,
                has_error: None,
                disabled: false,
                validator: None,
            },
        ]);

        // Validator is false -> cannot advance to s1 or s2; s0 gets marked interacted + error.
        assert!(!stepper.can_select(1));
        assert_eq!(stepper.next(), None);
        assert!(stepper.has_error(0));
        assert!(stepper.is_interacted(0));
        assert_eq!(stepper.selected_index(), 0);

        // Once validator returns true, advancing to s1 OR skipping optional s1 straight to s2 succeeds.
        valid_flag.set(true);
        assert!(stepper.can_select(2));
        let ev = stepper
            .select(2)
            .expect("step 2 reachable once s0 valid and s1 optional");
        assert_eq!(
            ev,
            StepSelectionEvent {
                previously_selected_index: 0,
                selected_index: 2
            }
        );
        assert!(stepper.is_completed(0));
        assert!(!stepper.has_error(0));

        // s0 is editable(false), so going back to s0 is blocked while going back to s1 works.
        assert!(!stepper.can_select(0));
        assert_eq!(stepper.select(0), None);
        assert!(stepper.can_select(1));
        assert_eq!(stepper.previous().map(|e| e.selected_index), Some(1));

        // Non-linear mode opens every enabled editable step.
        stepper.reset();
        stepper.set_linear(false);
        valid_flag.set(false);
        assert!(stepper.can_select(2));
        assert_eq!(stepper.select(2).map(|e| e.selected_index), Some(2));
    }

    #[gpui_kit::test]
    fn cdk_stepper_tab_list_keyboard_navigation_rtl_and_validation(cx: &mut TestAppContext) {
        struct StepperHarness {
            state: Entity<StepperState>,
            can_advance: Rc<Cell<bool>>,
            step0_focus: FocusHandle,
        }

        impl Render for StepperHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let flag = Rc::clone(&self.can_advance);
                CdkStepper::new("wizard")
                    .state(self.state.clone())
                    .accessibility_label("Setup wizard")
                    .step(
                        CdkStep::new("step-0", "Step 1")
                            .track_focus(&self.step0_focus)
                            .validator(move || flag.get())
                            .content(div().id("panel-0").test_support().child("Body 0")),
                    )
                    .step(
                        CdkStep::new("step-1", "Step 2")
                            .content(div().id("panel-1").test_support().child("Body 1")),
                    )
                    .step(
                        CdkStep::new("step-2", "Step 3")
                            .disabled(true)
                            .content(div().id("panel-2").test_support().child("Body 2")),
                    )
            }
        }

        cx.update(gpui_kit::init);
        let can_advance = Rc::new(Cell::new(false));
        let (window, entity) =
            crate::test_support::open_test_window(cx, Some(size(px(400.), px(240.))), |_, cx| {
                let state = cx.new(|_| StepperState::new(true));
                let step0_focus = cx.focus_handle();
                cx.new(|_| StepperHarness {
                    state,
                    can_advance: Rc::clone(&can_advance),
                    step0_focus,
                })
            });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find((ElementId::from("wizard"), "tablist")).role(),
                Some(Role::TabList)
            );
            assert_eq!(window.find("step-0").role(), Some(Role::Tab));
            assert_eq!(window.find("step-0").selected(), Some(true));
            assert_eq!(
                window.find((ElementId::from("step-0"), "panel")).role(),
                Some(Role::TabPanel)
            );
            assert!(window.find("panel-0").visible());

            // Focus step-0, move keyboard focus right to step-1, try Enter while invalid -> blocked.
            let f0 = entity.read(cx).step0_focus.clone();
            f0.focus(window, cx);
            window.render_frame(cx);
            window.press("right", cx);
            window.render_frame(cx);
            assert_eq!(window.find("step-1").focused(), Some(true));

            window.press("enter", cx);
            window.render_frame(cx);
            assert_eq!(entity.read(cx).state.read(cx).selected_index(), 0);
            assert!(entity.read(cx).state.read(cx).has_error(0));

            // Satisfy validator hook and press Space on step-1 -> switches to step-1.
            can_advance.set(true);
            window.press("space", cx);
            window.render_frame(cx);
            assert_eq!(entity.read(cx).state.read(cx).selected_index(), 1);
            assert_eq!(window.find("step-1").selected(), Some(true));
            assert!(window.try_find("panel-0").is_none());
            assert!(window.find("panel-1").visible());

            // In RTL, ArrowRight moves backward from step-1 to step-0 (skipping disabled step-2).
            Direction::Rtl.set_global(cx);
            window.press("right", cx);
            window.render_frame(cx);
            assert_eq!(window.find("step-0").focused(), Some(true));
        })
        .unwrap();
    }
}
