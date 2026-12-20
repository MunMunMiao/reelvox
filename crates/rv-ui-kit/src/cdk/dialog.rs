//! Headless CDK modal, focus-trapping, and modeless dialogs built on `gpui_kit::base::Dialog`.
//!
//! Fixes GPUI backdrop pass-through (穿透) by keeping `gpui_kit::base::DialogBackdrop` as
//! the structural wrapper while mounting a full-viewport `.occlude()` [`OverlayBackdrop`]
//! inside it and passing `.close_on_backdrop_press(false)` to `BaseDialog`. Every modal layer
//! mounts `.occlude()` + [`ScrollStrategy::Block`] (`DarkScrim` on `layer == 0`, `Transparent`
//! on stacked `layer > 0`), including `AlertDialog`s where `close_on_backdrop_press == false`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui_kit::base::{
    AlertDialog as BaseAlertDialog, Dialog as BaseDialog, DialogBackdrop, DialogDescription,
    DialogPopup, DialogTitle, POPUP_PRIORITY,
};
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, Empty, FocusHandle, Hsla, InteractiveElement,
    IntoElement, ParentElement, Pixels, Refineable as _, RenderOnce, SharedString, StyleRefinement,
    Styled, TestSupportExt, WeakFocusHandle, Window, div, px,
};

use crate::cdk::a11y::{FocusTrap, FocusTrapToken};
use crate::cdk::overlay::{
    BackdropDismissPredicate, DismissHandler, OverlayBackdrop, OverlayBackdropMode, OverlayId,
    OverlayKind, OverlayRegistry, OverlayScopeElement, OverlayToken, ScrollStrategy,
};
use crate::cdk::portal::ElementPortal;

static NEXT_DIALOG_OVERLAY_ID: AtomicU64 = AtomicU64::new(10_000);

fn next_dialog_overlay_id() -> OverlayId {
    NEXT_DIALOG_OVERLAY_ID.fetch_add(1, Ordering::Relaxed)
}

/// Callback invoked when a [`CdkDialog`] closes.
pub type DialogCloseHandler = Rc<dyn Fn(DialogCloseReason, &mut Window, &mut App)>;

/// Predicate checked before a [`CdkDialog`] closes for a given [`DialogCloseReason`].
pub type DialogCanClosePredicate = Rc<dyn Fn(DialogCloseReason, &Window, &App) -> bool>;

/// Click confirmation/cancellation predicate matching `gpui_kit::base::Dialog`.
pub type DialogButtonPredicate = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) -> bool>;

/// Modality contract for a [`CdkDialog`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DialogModality {
    /// Dims layer 0, mounts an `.occlude()` + scroll-blocking shield on every layer, and traps focus.
    #[default]
    Modal,
    /// Traps keyboard focus and handles Escape without mounting an `.occlude()` backdrop shield.
    TrapFocus,
    /// Floating modeless dialog without focus trapping or pointer occlusion.
    Modeless,
}

impl DialogModality {
    /// Returns the matching [`OverlayKind`] registered in [`OverlayRegistry`].
    pub const fn overlay_kind(self) -> OverlayKind {
        match self {
            Self::Modal => OverlayKind::Modal,
            Self::TrapFocus => OverlayKind::TrapFocus,
            Self::Modeless => OverlayKind::Modeless,
        }
    }

    /// Returns `true` when keyboard focus should be trapped inside the dialog.
    pub const fn traps_focus(self) -> bool {
        matches!(self, Self::Modal | Self::TrapFocus)
    }

    /// Returns `true` when pointer/hover/scroll behind the dialog must be occluded.
    pub const fn uses_backdrop_shield(self) -> bool {
        matches!(self, Self::Modal)
    }
}

/// Reason a [`CdkDialog`] requested or completed dismissal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogCloseReason {
    /// User clicked the backdrop shield outside the dialog popup.
    Backdrop,
    /// User pressed `Escape` or invoked the base dialog's cancel action.
    Escape,
    /// User confirmed/submitted via dialog OK action.
    Action,
    /// Closed imperatively via [`CdkDialogRef::close`] or [`CdkDialogRef::force_close`].
    Programmatic,
}

/// Configuration options for [`CdkDialog`].
#[derive(Clone)]
pub struct CdkDialogConfig {
    /// Modality level (`Modal`, `TrapFocus`, or `Modeless`).
    pub modality: DialogModality,
    /// Uses `gpui_kit::base::AlertDialog` (`Role::AlertDialog`) when `true`.
    pub is_alert: bool,
    /// Stacking depth (`0` renders `DarkScrim` when `backdrop_color` is set; `> 0` renders `Transparent`).
    pub layer: usize,
    /// Whether this dialog layer is the topmost interactive dialog layer.
    pub topmost: bool,
    /// Allows `Escape` to dismiss when `topmost` and no popup/tooltip sits above.
    pub close_on_escape: bool,
    /// Allows Left clicks on the backdrop below `dismiss_below_y` to dismiss.
    pub close_on_backdrop_press: bool,
    /// Minimum window Y coordinate where backdrop clicks trigger dismissal.
    pub dismiss_below_y: Pixels,
    /// Scrim color used on `layer == 0` modals (`Transparent` `.occlude()` is used when `None` or `layer > 0`).
    pub backdrop_color: Option<Hsla>,
    /// Scroll strategy applied on the backdrop shield (`ScrollStrategy::Block` by default).
    pub scroll_strategy: ScrollStrategy,
    /// Optional accessible dialog title/label.
    pub accessibility_label: Option<SharedString>,
    /// Optional accessible dialog description.
    pub accessibility_description: Option<SharedString>,
    /// Optional explicit child control focused when the dialog opens.
    pub initial_focus: Option<FocusHandle>,
    /// Restores focus back to the pre-dialog focus handle when closing (default `true`).
    pub restore_focus: bool,
}

impl std::fmt::Debug for CdkDialogConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdkDialogConfig")
            .field("modality", &self.modality)
            .field("is_alert", &self.is_alert)
            .field("layer", &self.layer)
            .field("topmost", &self.topmost)
            .field("close_on_escape", &self.close_on_escape)
            .field("close_on_backdrop_press", &self.close_on_backdrop_press)
            .field("dismiss_below_y", &self.dismiss_below_y)
            .field("backdrop_color", &self.backdrop_color)
            .field("scroll_strategy", &self.scroll_strategy)
            .field("accessibility_label", &self.accessibility_label)
            .field("accessibility_description", &self.accessibility_description)
            .field("restore_focus", &self.restore_focus)
            .finish()
    }
}

impl Default for CdkDialogConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl CdkDialogConfig {
    /// Creates default modal configuration with backdrop occlusion + `ScrollStrategy::Block`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            modality: DialogModality::Modal,
            is_alert: false,
            layer: 0,
            topmost: true,
            close_on_escape: true,
            close_on_backdrop_press: true,
            dismiss_below_y: px(0.),
            backdrop_color: None,
            scroll_strategy: ScrollStrategy::Block,
            accessibility_label: None,
            accessibility_description: None,
            initial_focus: None,
            restore_focus: true,
        }
    }

    /// Computes the [`OverlayBackdropMode`] for this configuration.
    ///
    /// - `Modal` layer `0` uses `DarkScrim(color)` when `backdrop_color` is set, otherwise `Transparent` (still `.occlude()`!).
    /// - `Modal` layer `> 0` always uses `Transparent` so parent modals are not double-darkened while still blocking all pass-through.
    /// - `TrapFocus` and `Modeless` return `OverlayBackdropMode::None`.
    pub fn backdrop_mode(&self) -> OverlayBackdropMode {
        if !self.modality.uses_backdrop_shield() {
            return OverlayBackdropMode::None;
        }
        if self.layer == 0
            && let Some(color) = self.backdrop_color
        {
            OverlayBackdropMode::DarkScrim(color)
        } else {
            OverlayBackdropMode::Transparent
        }
    }
}

struct ActiveDialogTokens {
    _overlay: OverlayToken,
    _focus_trap: Option<FocusTrapToken>,
}

/// Controller/handle for an instance of [`CdkDialog`].
#[derive(Clone)]
pub struct CdkDialogRef {
    overlay_id: OverlayId,
    open: Rc<Cell<bool>>,
    focus_trap: FocusTrap,
    restore_origin: Rc<RefCell<Option<WeakFocusHandle>>>,
    active_tokens: Rc<RefCell<Option<ActiveDialogTokens>>>,
    needs_initial_focus: Rc<Cell<bool>>,
    background_dismissed_on_open: Rc<Cell<bool>>,
    can_close: Rc<RefCell<Option<DialogCanClosePredicate>>>,
    on_close: Rc<RefCell<Option<DialogCloseHandler>>>,
}

impl std::fmt::Debug for CdkDialogRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdkDialogRef")
            .field("overlay_id", &self.overlay_id)
            .field("open", &self.open.get())
            .field("has_active_tokens", &self.active_tokens.borrow().is_some())
            .finish()
    }
}

impl CdkDialogRef {
    /// Creates a closed [`CdkDialogRef`] owning a fresh [`FocusTrap`] and unique [`OverlayId`].
    #[must_use]
    pub fn new(cx: &App) -> Self {
        Self::with_open(false, cx)
    }

    /// Creates a [`CdkDialogRef`] with an initial open state.
    #[must_use]
    pub fn with_open(open: bool, cx: &App) -> Self {
        Self {
            overlay_id: next_dialog_overlay_id(),
            open: Rc::new(Cell::new(open)),
            focus_trap: FocusTrap::new(cx),
            restore_origin: Rc::new(RefCell::new(None)),
            active_tokens: Rc::new(RefCell::new(None)),
            needs_initial_focus: Rc::new(Cell::new(open)),
            background_dismissed_on_open: Rc::new(Cell::new(false)),
            can_close: Rc::new(RefCell::new(None)),
            on_close: Rc::new(RefCell::new(None)),
        }
    }

    /// Returns this dialog's unique [`OverlayId`] in [`OverlayRegistry`].
    pub const fn overlay_id(&self) -> OverlayId {
        self.overlay_id
    }

    /// Returns the dialog's owned [`FocusTrap`].
    pub fn focus_trap(&self) -> &FocusTrap {
        &self.focus_trap
    }

    /// Returns `true` while the dialog is marked open.
    pub fn is_open(&self) -> bool {
        self.open.get()
    }

    /// Registers a predicate checked before dismissing via backdrop, Escape, or `close()`.
    pub fn set_can_close(
        &self,
        predicate: impl Fn(DialogCloseReason, &Window, &App) -> bool + 'static,
    ) {
        *self.can_close.borrow_mut() = Some(Rc::new(predicate));
    }

    /// Registers a callback fired whenever the dialog closes.
    pub fn set_on_close(
        &self,
        handler: impl Fn(DialogCloseReason, &mut Window, &mut App) + 'static,
    ) {
        *self.on_close.borrow_mut() = Some(Rc::new(handler));
    }

    /// Opens the dialog, capturing current window focus for later single-shot restoration.
    pub fn open(&self, window: &mut Window, cx: &mut App) {
        if !self.open.get() && self.restore_origin.borrow().is_none() {
            *self.restore_origin.borrow_mut() = window.focused(cx).map(|h| h.downgrade());
        }
        self.open.set(true);
        self.needs_initial_focus.set(true);
        self.background_dismissed_on_open.set(false);
        window.refresh();
    }

    /// Requests dismissal with `reason`; respects `can_close` and returns `true` when closed.
    pub fn close(&self, reason: DialogCloseReason, window: &mut Window, cx: &mut App) -> bool {
        let allowed = self
            .can_close
            .borrow()
            .as_ref()
            .is_none_or(|pred| pred(reason, window, cx));
        if !allowed {
            return false;
        }
        self.force_close(reason, true, window, cx);
        true
    }

    /// Closes the dialog immediately, bypassing `can_close`.
    pub fn force_close(
        &self,
        reason: DialogCloseReason,
        restore_focus: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.open.set(false);
        self.needs_initial_focus.set(false);
        self.background_dismissed_on_open.set(false);
        self.active_tokens.borrow_mut().take();
        if restore_focus {
            self.focus_trap
                .restore_focus_once(&mut self.restore_origin.borrow_mut(), window, cx);
        } else {
            self.restore_origin.borrow_mut().take();
        }
        let handler = self.on_close.borrow().clone();
        if let Some(handler) = handler {
            handler(reason, window, cx);
        }
        window.refresh();
    }

    fn sync_closed(&self, restore_focus: bool, window: &mut Window, cx: &mut App) {
        self.open.set(false);
        self.needs_initial_focus.set(false);
        self.background_dismissed_on_open.set(false);
        self.active_tokens.borrow_mut().take();
        if restore_focus {
            self.focus_trap
                .restore_focus_once(&mut self.restore_origin.borrow_mut(), window, cx);
        } else {
            self.restore_origin.borrow_mut().take();
        }
    }

    fn sync_open(&self, config: &CdkDialogConfig, window: &mut Window, cx: &mut App) {
        self.open.set(true);
        let first_mount = self.active_tokens.borrow().is_none();
        if first_mount {
            if self.restore_origin.borrow().is_none() {
                *self.restore_origin.borrow_mut() = window.focused(cx).map(|h| h.downgrade());
            }
            self.needs_initial_focus.set(true);
        }

        let overlay = OverlayRegistry::push_overlay(
            window,
            self.overlay_id,
            config.modality.overlay_kind(),
            None,
            Some(config.layer),
            Some(config.topmost),
            Some(self.focus_trap.root.downgrade()),
            cx,
        );
        let mut active_tokens = self.active_tokens.borrow_mut();
        let preserved_focus_trap = active_tokens
            .as_mut()
            .and_then(|tokens| tokens._focus_trap.take());
        let focus_trap = if config.modality.traps_focus() {
            Some(preserved_focus_trap.unwrap_or_else(|| self.focus_trap.push_active(window, cx)))
        } else {
            None
        };
        *active_tokens = Some(ActiveDialogTokens {
            _overlay: overlay,
            _focus_trap: focus_trap,
        });

        if config.modality == DialogModality::Modal
            && !self.background_dismissed_on_open.replace(true)
        {
            OverlayRegistry::dismiss_background_overlays(window, cx);
        }

        if config.modality.traps_focus() && self.needs_initial_focus.replace(false) {
            let trap = self.focus_trap.clone();
            let initial_focus = config.initial_focus.clone();
            window.defer(cx, move |window, cx| {
                if !trap.is_paused(window, cx) && !trap.root.contains_focused(window, cx) {
                    trap.focus_initial_or_first(initial_focus.as_ref(), window, cx);
                }
            });
        }
    }

    fn can_dismiss(&self, reason: DialogCloseReason, window: &Window, cx: &App) -> bool {
        self.can_close
            .borrow()
            .as_ref()
            .is_none_or(|pred| pred(reason, window, cx))
    }
}

/// Occluding drawer/sheet backdrop built on [`OverlayBackdrop`] + optional [`ElementPortal`].
#[derive(IntoElement)]
pub struct CdkDrawerBackdrop {
    id: ElementId,
    mode: OverlayBackdropMode,
    top_inset: Pixels,
    dismiss_below_y: Pixels,
    scroll_strategy: ScrollStrategy,
    close_on_press: bool,
    portal_priority: Option<usize>,
    can_dismiss: Option<BackdropDismissPredicate>,
    on_dismiss: Option<DismissHandler>,
    style: StyleRefinement,
}

impl std::fmt::Debug for CdkDrawerBackdrop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdkDrawerBackdrop")
            .field("id", &self.id)
            .field("mode", &self.mode)
            .field("top_inset", &self.top_inset)
            .field("dismiss_below_y", &self.dismiss_below_y)
            .field("scroll_strategy", &self.scroll_strategy)
            .field("close_on_press", &self.close_on_press)
            .field("portal_priority", &self.portal_priority)
            .finish()
    }
}

impl Default for CdkDrawerBackdrop {
    fn default() -> Self {
        Self::new()
    }
}

impl Styled for CdkDrawerBackdrop {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl CdkDrawerBackdrop {
    /// Creates an active [`CdkDrawerBackdrop`] with `.occlude()` and [`ScrollStrategy::Block`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            id: ElementId::from("cdk-drawer-backdrop"),
            mode: OverlayBackdropMode::Transparent,
            top_inset: px(0.),
            dismiss_below_y: px(0.),
            scroll_strategy: ScrollStrategy::Block,
            close_on_press: true,
            portal_priority: None,
            can_dismiss: None,
            on_dismiss: None,
            style: StyleRefinement::default(),
        }
    }

    /// Sets the element id used by GPUI hit-testing and test queries.
    #[must_use]
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    /// Sets the backdrop visual/occlusion mode.
    #[must_use]
    pub fn mode(mut self, mode: OverlayBackdropMode) -> Self {
        self.mode = mode;
        self
    }

    /// Convenience helper setting [`OverlayBackdropMode::DarkScrim`].
    #[must_use]
    pub fn scrim_color(mut self, color: Hsla) -> Self {
        self.mode = OverlayBackdropMode::DarkScrim(color);
        self
    }

    /// Starts the drawer hit shield `top_inset` logical pixels below the top of the viewport.
    #[must_use]
    pub fn top_inset(mut self, top_inset: Pixels) -> Self {
        self.top_inset = top_inset;
        self
    }

    /// Ignores dismiss clicks above `y`.
    #[must_use]
    pub fn dismiss_below_y(mut self, y: Pixels) -> Self {
        self.dismiss_below_y = y;
        self
    }

    /// Sets the [`ScrollStrategy`] (`ScrollStrategy::Block` by default).
    #[must_use]
    pub fn scroll_strategy(mut self, strategy: ScrollStrategy) -> Self {
        self.scroll_strategy = strategy;
        self
    }

    /// Controls whether pressing the drawer backdrop fires `on_dismiss`.
    #[must_use]
    pub fn close_on_press(mut self, close_on_press: bool) -> Self {
        self.close_on_press = close_on_press;
        self
    }

    /// Projects this drawer backdrop inside an [`ElementPortal`] at `priority` (defaults to inline).
    #[must_use]
    pub fn portal_priority(mut self, priority: usize) -> Self {
        self.portal_priority = Some(priority);
        self
    }

    /// Uses default [`POPUP_PRIORITY`] portal projection for standalone drawer usage.
    #[must_use]
    pub fn in_portal(mut self) -> Self {
        self.portal_priority = Some(POPUP_PRIORITY);
        self
    }

    /// Sets a dynamic predicate guarding dismissal.
    #[must_use]
    pub fn can_dismiss(mut self, predicate: impl Fn(&Window, &App) -> bool + 'static) -> Self {
        self.can_dismiss = Some(Rc::new(predicate));
        self
    }

    /// Registers the dismiss handler invoked when the user presses an eligible backdrop region.
    #[must_use]
    pub fn on_dismiss(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for CdkDrawerBackdrop {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let mut backdrop = OverlayBackdrop::new()
            .id(self.id)
            .mode(self.mode)
            .top_inset(self.top_inset)
            .dismiss_below_y(self.dismiss_below_y)
            .scroll_strategy(self.scroll_strategy)
            .dismiss_on_press(self.close_on_press)
            .dismiss_on_any_button(false)
            .can_dismiss_predicate(self.can_dismiss)
            .on_dismiss_handler(self.on_dismiss);
        backdrop.style().refine(&self.style);

        if let Some(priority) = self.portal_priority {
            ElementPortal::new(backdrop)
                .priority(priority)
                .full_viewport(true)
                .build(window)
        } else {
            backdrop.into_any_element()
        }
    }
}

/// Headless CDK dialog builder backed by `gpui_kit::base::Dialog` / `AlertDialog`,
/// inner `.occlude()` [`OverlayBackdrop`], and [`FocusTrap`].
#[derive(IntoElement)]
pub struct CdkDialog {
    dialog_ref: CdkDialogRef,
    open_override: Option<bool>,
    config: CdkDialogConfig,
    title: Option<AnyElement>,
    description: Option<AnyElement>,
    content: Vec<AnyElement>,
    backdrop_style: StyleRefinement,
    popup_style: StyleRefinement,
    host_style: StyleRefinement,
    on_ok: Option<DialogButtonPredicate>,
    on_cancel: Option<DialogButtonPredicate>,
    on_close_override: Option<DialogCloseHandler>,
    can_close_override: Option<DialogCanClosePredicate>,
}

impl std::fmt::Debug for CdkDialog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CdkDialog")
            .field("dialog_ref", &self.dialog_ref)
            .field("open_override", &self.open_override)
            .field("config", &self.config)
            .field("has_title", &self.title.is_some())
            .field("has_description", &self.description.is_some())
            .field("content_len", &self.content.len())
            .finish()
    }
}

impl Styled for CdkDialog {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.popup_style
    }
}

impl ParentElement for CdkDialog {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.content.extend(elements);
    }
}

impl CdkDialog {
    /// Creates a headless [`CdkDialog`] bound to `dialog_ref`.
    #[must_use]
    pub fn new(dialog_ref: CdkDialogRef) -> Self {
        Self {
            dialog_ref,
            open_override: None,
            config: CdkDialogConfig::new(),
            title: None,
            description: None,
            content: Vec::new(),
            backdrop_style: StyleRefinement::default(),
            popup_style: StyleRefinement::default(),
            host_style: StyleRefinement::default(),
            on_ok: None,
            on_cancel: None,
            on_close_override: None,
            can_close_override: None,
        }
    }

    /// Overrides the open state instead of reading `dialog_ref.is_open()`.
    #[must_use]
    pub fn open(mut self, open: bool) -> Self {
        self.open_override = Some(open);
        self
    }

    /// Replaces the entire [`CdkDialogConfig`].
    #[must_use]
    pub fn config(mut self, config: CdkDialogConfig) -> Self {
        self.config = config;
        self
    }

    /// Sets [`DialogModality`] (`Modal`, `TrapFocus`, or `Modeless`).
    #[must_use]
    pub fn modality(mut self, modality: DialogModality) -> Self {
        self.config.modality = modality;
        self
    }

    /// Marks this dialog as an alert dialog (`Role::AlertDialog` via `gpui_kit::base::AlertDialog`).
    #[must_use]
    pub fn alert_dialog(mut self, is_alert: bool) -> Self {
        self.config.is_alert = is_alert;
        self
    }

    /// Sets the dialog stacking depth (`0` for root modal, `> 0` for stacked modals).
    #[must_use]
    pub fn layer(mut self, layer: usize) -> Self {
        self.config.layer = layer;
        self
    }

    /// Sets whether this dialog layer is currently topmost.
    #[must_use]
    pub fn topmost(mut self, topmost: bool) -> Self {
        self.config.topmost = topmost;
        self
    }

    /// Controls whether `Escape` dismisses the dialog.
    #[must_use]
    pub fn close_on_escape(mut self, close: bool) -> Self {
        self.config.close_on_escape = close;
        self
    }

    /// Controls whether Left clicking the backdrop dismisses the dialog.
    ///
    /// Even when `false`, `DialogModality::Modal` always keeps `.occlude()` and
    /// `ScrollStrategy::Block` active so underlying widgets never hover, click, or scroll.
    #[must_use]
    pub fn close_on_backdrop_press(mut self, close: bool) -> Self {
        self.config.close_on_backdrop_press = close;
        self
    }

    /// Ignores backdrop clicks above window Y coordinate `y`.
    #[must_use]
    pub fn dismiss_below_y(mut self, y: Pixels) -> Self {
        self.config.dismiss_below_y = y;
        self
    }

    /// Sets the dark scrim color used on `layer == 0` modals.
    #[must_use]
    pub fn backdrop_color(mut self, color: Hsla) -> Self {
        self.config.backdrop_color = Some(color);
        self
    }

    /// Sets the [`ScrollStrategy`] applied to the backdrop shield (`Block` by default).
    #[must_use]
    pub fn scroll_strategy(mut self, strategy: ScrollStrategy) -> Self {
        self.config.scroll_strategy = strategy;
        self
    }

    /// Sets the accessible dialog label.
    #[must_use]
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.config.accessibility_label = Some(label.into());
        self
    }

    /// Sets the accessible dialog description.
    #[must_use]
    pub fn accessibility_description(mut self, description: impl Into<SharedString>) -> Self {
        self.config.accessibility_description = Some(description.into());
        self
    }

    /// Sets an initial child focus target focused when the dialog mounts.
    #[must_use]
    pub fn initial_focus(mut self, handle: FocusHandle) -> Self {
        self.config.initial_focus = Some(handle);
        self
    }

    /// Controls whether focus returns to the pre-open focus handle on close.
    #[must_use]
    pub fn restore_focus(mut self, restore: bool) -> Self {
        self.config.restore_focus = restore;
        self
    }

    /// Sets the title element rendered inside `gpui_kit::base::DialogTitle`.
    #[must_use]
    pub fn title(mut self, title: impl IntoElement) -> Self {
        self.title = Some(title.into_any_element());
        self
    }

    /// Sets the description element rendered inside `gpui_kit::base::DialogDescription`.
    #[must_use]
    pub fn description(mut self, description: impl IntoElement) -> Self {
        self.description = Some(description.into_any_element());
        self
    }

    /// Applies style refinements to the inner `OverlayBackdrop` (e.g., presence opacity).
    #[must_use]
    pub fn refine_backdrop_style(mut self, style: StyleRefinement) -> Self {
        self.backdrop_style.refine(&style);
        self
    }

    /// Applies style refinements to `BaseDialog`'s host container (e.g., drawer alignment).
    #[must_use]
    pub fn refine_host_style(mut self, style: StyleRefinement) -> Self {
        self.host_style.refine(&style);
        self
    }

    /// Registers an optional OK click interceptor matching `BaseDialog::on_ok`.
    #[must_use]
    pub fn on_ok(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) -> bool + 'static,
    ) -> Self {
        self.on_ok = Some(Rc::new(handler));
        self
    }

    /// Registers an optional cancel click interceptor matching `BaseDialog::on_cancel`.
    #[must_use]
    pub fn on_cancel(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) -> bool + 'static,
    ) -> Self {
        self.on_cancel = Some(Rc::new(handler));
        self
    }

    /// Registers a close guard predicate on this render pass.
    #[must_use]
    pub fn can_close(
        mut self,
        predicate: impl Fn(DialogCloseReason, &Window, &App) -> bool + 'static,
    ) -> Self {
        self.can_close_override = Some(Rc::new(predicate));
        self
    }

    /// Registers a close handler on this render pass.
    #[must_use]
    pub fn on_close(
        mut self,
        handler: impl Fn(DialogCloseReason, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_close_override = Some(Rc::new(handler));
        self
    }

    fn build_backdrop(&self) -> Option<AnyElement> {
        let mode = self.config.backdrop_mode();
        if !mode.is_active() {
            return None;
        }

        let layer = self.config.layer;
        let topmost = self.config.topmost;
        let restore_focus = self.config.restore_focus;
        let dialog_ref = self.dialog_ref.clone();
        let dialog_ref_for_dismiss = self.dialog_ref.clone();

        let mut inner = OverlayBackdrop::new()
            .id(("cdk-dialog-backdrop-shield", layer as u64))
            .mode(mode)
            .dismiss_below_y(self.config.dismiss_below_y)
            .scroll_strategy(self.config.scroll_strategy)
            .dismiss_on_press(self.config.close_on_backdrop_press)
            .dismiss_on_any_button(false)
            .can_dismiss(move |window, cx| {
                topmost
                    && OverlayRegistry::is_topmost_modal(window, dialog_ref.overlay_id(), cx)
                    && dialog_ref.can_dismiss(DialogCloseReason::Backdrop, window, cx)
            })
            .on_dismiss(move |window, cx| {
                dialog_ref_for_dismiss.force_close(
                    DialogCloseReason::Backdrop,
                    restore_focus,
                    window,
                    cx,
                );
            });
        inner.style().refine(&self.backdrop_style);

        Some(
            DialogBackdrop::new()
                .absolute()
                .inset_0()
                .child(inner)
                .into_any_element(),
        )
    }

    fn build_popup(mut self) -> AnyElement {
        let layer = self.config.layer;
        let focus_trap = self.dialog_ref.focus_trap().clone();
        let traps_focus = self.config.modality.traps_focus();
        let is_modal = self.config.modality.uses_backdrop_shield();
        let overlay_id = self.dialog_ref.overlay_id();

        let mut body = div()
            .id(("cdk-dialog-body", layer as u64))
            .on_any_mouse_down(|_, _, cx| {
                cx.stop_propagation();
            });
        if traps_focus {
            body = body.on_key_down(move |event, window, cx| {
                focus_trap.trap_tab(&event.keystroke, window, cx);
            });
        }
        if let Some(title) = self.title.take() {
            body = body.child(DialogTitle::new().child(title));
        }
        if let Some(description) = self.description.take() {
            body = body.child(DialogDescription::new().child(description));
        }
        for child in self.content.drain(..) {
            body = body.child(child);
        }

        let mut popup = DialogPopup::new().child(OverlayScopeElement::new(
            Some(overlay_id),
            is_modal,
            body.test_support().into_any_element(),
        ));
        popup.style().refine(&self.popup_style);
        popup.into_any_element()
    }
}

impl RenderOnce for CdkDialog {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if let Some(pred) = self.can_close_override.take() {
            *self.dialog_ref.can_close.borrow_mut() = Some(pred);
        }
        if let Some(handler) = self.on_close_override.take() {
            *self.dialog_ref.on_close.borrow_mut() = Some(handler);
        }

        let is_open = self
            .open_override
            .unwrap_or_else(|| self.dialog_ref.is_open());
        if !is_open {
            self.dialog_ref
                .sync_closed(self.config.restore_focus, window, cx);
            return Empty.into_any_element();
        }

        self.dialog_ref.sync_open(&self.config, window, cx);

        let backdrop = self.build_backdrop();
        let host_style = self.host_style.clone();
        let layer = self.config.layer;
        let a11y_modal_topmost =
            self.config.modality == DialogModality::Modal && self.config.topmost;
        let close_on_escape = self.config.close_on_escape && self.config.topmost;
        let dismiss_below_y = self.config.dismiss_below_y;
        let focus_handle = self.dialog_ref.focus_trap().root.clone();
        let label = self.config.accessibility_label.clone();
        let description = self.config.accessibility_description.clone();
        let restore_focus = self.config.restore_focus;
        let is_alert = self.config.is_alert;
        let on_ok = self.on_ok.take();
        let on_cancel = self.on_cancel.take();
        let dialog_ref = self.dialog_ref.clone();
        let popup = self.build_popup();

        let request_close = Rc::new(move |is_ok: bool, window: &mut Window, cx: &mut App| {
            let reason = if is_ok {
                DialogCloseReason::Action
            } else {
                DialogCloseReason::Escape
            };
            if reason == DialogCloseReason::Escape {
                if OverlayRegistry::dismiss_active_tooltip_if_visible(window, cx) {
                    return;
                }
                if OverlayRegistry::has_active_popup(window, cx) {
                    return;
                }
                if !OverlayRegistry::is_topmost_overlay(window, dialog_ref.overlay_id(), cx) {
                    return;
                }
            }
            if dialog_ref.can_dismiss(reason, window, cx) {
                dialog_ref.force_close(reason, restore_focus, window, cx);
            }
        });

        if is_alert {
            let mut dialog = BaseAlertDialog::new(cx)
                .open(true)
                .layer(layer, a11y_modal_topmost)
                .focus_handle(focus_handle)
                .close_on_escape(close_on_escape)
                .dismiss_below_y(dismiss_below_y)
                .popup(popup)
                .request_close({
                    let request_close = Rc::clone(&request_close);
                    move |is_ok, window, cx| request_close(is_ok, window, cx)
                });
            dialog.style().refine(&host_style);
            if let Some(backdrop) = backdrop {
                dialog = dialog.backdrop(backdrop);
            }
            if let Some(label) = label {
                dialog = dialog.accessibility_label(label);
            }
            if let Some(description) = description {
                dialog = dialog.accessibility_description(description);
            }
            if let Some(on_ok) = on_ok {
                dialog = dialog.on_ok(move |ev, window, cx| on_ok(ev, window, cx));
            }
            if let Some(on_cancel) = on_cancel {
                dialog = dialog.on_cancel(move |ev, window, cx| on_cancel(ev, window, cx));
            }
            dialog.into_any_element()
        } else {
            // CRITICAL: Pass `close_on_backdrop_press(false)` to BaseDialog so BaseDialog's own
            // outer mouse-down listener never breaks or bypasses our `.occlude()` inner shield;
            // `OverlayBackdrop` inside `DialogBackdrop` owns backdrop press + scroll blocking.
            let mut dialog = BaseDialog::new(cx)
                .open(true)
                .layer(layer, a11y_modal_topmost)
                .focus_handle(focus_handle)
                .close_on_escape(close_on_escape)
                .close_on_backdrop_press(false)
                .dismiss_below_y(dismiss_below_y)
                .popup(popup)
                .request_close({
                    let request_close = Rc::clone(&request_close);
                    move |is_ok, window, cx| request_close(is_ok, window, cx)
                });
            dialog.style().refine(&host_style);
            if let Some(backdrop) = backdrop {
                dialog = dialog.backdrop(backdrop);
            }
            if let Some(label) = label {
                dialog = dialog.accessibility_label(label);
            }
            if let Some(description) = description {
                dialog = dialog.accessibility_description(description);
            }
            if let Some(on_ok) = on_ok {
                dialog = dialog.on_ok(move |ev, window, cx| on_ok(ev, window, cx));
            }
            if let Some(on_cancel) = on_cancel {
                dialog = dialog.on_cancel(move |ev, window, cx| on_cancel(ev, window, cx));
            }
            dialog.into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use gpui_kit::test::{TestQueryExt, TestWindowExt};
    use gpui_kit::{
        AppContext as _, Context, IntoElement, ParentElement, Render, Role, ScrollDelta,
        StatefulInteractiveElement as _, Styled, TestSupportExt, Window, div, hsla, point, px,
        size,
    };

    use super::*;
    use crate::test_support::open_test_window;

    struct DialogHarness {
        dialog_0: CdkDialogRef,
        dialog_1: CdkDialogRef,
        modality: DialogModality,
        is_alert: bool,
        close_on_backdrop_press: bool,
        d1_close_on_backdrop_press: bool,
        can_close_flag: bool,
        light_scrim: Hsla,
        dark_scrim: Hsla,
        use_dark_scrim: bool,
        drawer_open: bool,
        trigger_focus: FocusHandle,
        btn_a_focus: FocusHandle,
        btn_b_focus: FocusHandle,
        bg_clicks: Rc<Cell<usize>>,
        bg_hovers: Rc<Cell<usize>>,
        bg_scrolls: Rc<Cell<usize>>,
        parent_modal_clicks: Rc<Cell<usize>>,
        drawer_dismisses: Rc<Cell<usize>>,
        close_reasons: Rc<RefCell<Vec<(usize, DialogCloseReason)>>>,
    }

    impl Render for DialogHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let bg_clicks = Rc::clone(&self.bg_clicks);
            let bg_hovers = Rc::clone(&self.bg_hovers);
            let bg_scrolls = Rc::clone(&self.bg_scrolls);
            let parent_modal_clicks = Rc::clone(&self.parent_modal_clicks);
            let drawer_dismisses = Rc::clone(&self.drawer_dismisses);

            let trigger_btn = div()
                .id("dialog-bg-trigger")
                .mt(px(24.))
                .ml(px(24.))
                .w(px(140.))
                .h(px(36.))
                .on_hover(move |hovered, _, _| {
                    if *hovered {
                        bg_hovers.set(bg_hovers.get() + 1);
                    }
                })
                .on_click(move |_, _, _| {
                    bg_clicks.set(bg_clicks.get() + 1);
                })
                .test_support()
                .track_focus(&self.trigger_focus);

            let bg_scroll = div()
                .id("dialog-bg-scroll")
                .size_full()
                .on_scroll(move |_, _, _| {
                    bg_scrolls.set(bg_scrolls.get() + 1);
                })
                .child(trigger_btn)
                .test_support();

            let scrim = if self.use_dark_scrim {
                self.dark_scrim
            } else {
                self.light_scrim
            };

            let layer0_topmost = !self.dialog_1.is_open();
            let can_close_flag = self.can_close_flag;
            let reasons0 = Rc::clone(&self.close_reasons);
            let reasons1 = Rc::clone(&self.close_reasons);

            let d0 = CdkDialog::new(self.dialog_0.clone())
                .modality(self.modality)
                .alert_dialog(self.is_alert)
                .layer(0)
                .topmost(layer0_topmost)
                .backdrop_color(scrim)
                .close_on_backdrop_press(self.close_on_backdrop_press)
                .initial_focus(self.btn_a_focus.clone())
                .w(px(220.))
                .h(px(130.))
                .title(div().id("d0-title").child("Confirm"))
                .description(div().id("d0-desc").child("Proceed?"))
                .can_close(move |_, _, _| can_close_flag)
                .on_close(move |reason, _, _| {
                    reasons0.borrow_mut().push((0, reason));
                })
                .child(
                    div()
                        .id("d0-btn-a")
                        .w(px(90.))
                        .h(px(32.))
                        .on_click(move |_, _, _| {
                            parent_modal_clicks.set(parent_modal_clicks.get() + 1);
                        })
                        .test_support()
                        .track_focus(&self.btn_a_focus),
                )
                .child(
                    div()
                        .id("d0-btn-b")
                        .test_support()
                        .track_focus(&self.btn_b_focus)
                        .w(px(90.))
                        .h(px(32.)),
                );

            let d1 = CdkDialog::new(self.dialog_1.clone())
                .modality(DialogModality::Modal)
                .layer(1)
                .topmost(true)
                .backdrop_color(scrim)
                .close_on_backdrop_press(self.d1_close_on_backdrop_press)
                .w(px(150.))
                .h(px(90.))
                .on_close(move |reason, _, _| {
                    reasons1.borrow_mut().push((1, reason));
                })
                .child(div().id("d1-inner").test_support().w(px(80.)).h(px(28.)));

            let view = cx.entity();
            let mut root = div()
                .id("dialog-root")
                .size_full()
                .child(bg_scroll)
                .child(d0)
                .child(d1);

            if self.drawer_open {
                root = root.child(
                    CdkDrawerBackdrop::new()
                        .id("drawer-backdrop")
                        .in_portal()
                        .scrim_color(scrim)
                        .scroll_strategy(ScrollStrategy::Block)
                        .on_dismiss(move |_, cx| {
                            drawer_dismisses.set(drawer_dismisses.get() + 1);
                            view.update(cx, |this, cx| {
                                this.drawer_open = false;
                                cx.notify();
                            });
                        }),
                );
            }

            root
        }
    }

    fn new_harness(
        cx: &mut gpui_kit::TestAppContext,
    ) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<DialogHarness>) {
        let theme_id = rv_core::ColorThemeId::default();
        let tokens_light = rv_core::ThemeTokens::light(theme_id);
        let tokens_dark = rv_core::ThemeTokens::dark(theme_id);
        let light_scrim = hsla(0., 0., 0., tokens_light.scrim.a);
        let dark_scrim = hsla(0., 0., 0., tokens_dark.scrim.a);

        cx.update(gpui_kit::init);
        open_test_window(cx, Some(size(px(480.), px(360.))), move |_, cx| {
            let trigger_focus = cx.focus_handle().tab_stop(true);
            let btn_a_focus = cx.focus_handle().tab_stop(true);
            let btn_b_focus = cx.focus_handle().tab_stop(true);
            let dialog_0 = CdkDialogRef::new(cx);
            let dialog_1 = CdkDialogRef::new(cx);
            cx.new(|_| DialogHarness {
                dialog_0,
                dialog_1,
                modality: DialogModality::Modal,
                is_alert: false,
                close_on_backdrop_press: true,
                d1_close_on_backdrop_press: true,
                can_close_flag: true,
                light_scrim,
                dark_scrim,
                use_dark_scrim: false,
                drawer_open: false,
                trigger_focus,
                btn_a_focus,
                btn_b_focus,
                bg_clicks: Rc::new(Cell::new(0)),
                bg_hovers: Rc::new(Cell::new(0)),
                bg_scrolls: Rc::new(Cell::new(0)),
                parent_modal_clicks: Rc::new(Cell::new(0)),
                drawer_dismisses: Rc::new(Cell::new(0)),
                close_reasons: Rc::new(RefCell::new(Vec::new())),
            })
        })
    }

    #[gpui_kit::test]
    async fn alert_dialog_blocks_hover_click_and_scroll_even_with_backdrop_press_disabled(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (handle, view) = new_harness(cx);
        view.update(cx, |this, cx| {
            this.is_alert = true;
            this.close_on_backdrop_press = false;
            cx.notify();
        });

        let (bg_clicks, bg_hovers, bg_scrolls, dialog_0) = view.update(cx, |this, _| {
            (
                Rc::clone(&this.bg_clicks),
                Rc::clone(&this.bg_hovers),
                Rc::clone(&this.bg_scrolls),
                this.dialog_0.clone(),
            )
        });

        cx.update_window(handle, |_, window, cx| {
            dialog_0.open(window, cx);
            window.render_frame(cx);
            assert!(!window.find_all_by_role(Role::AlertDialog).is_empty());

            window.hover("dialog-bg-trigger", cx);
            window.click("dialog-bg-trigger", cx);
            window.right_click("dialog-bg-trigger", cx);
            window.scroll("dialog-bg-scroll", ScrollDelta::Lines(point(0.0, -4.0)), cx);
            window.render_frame(cx);
        })
        .unwrap();

        assert!(
            dialog_0.is_open(),
            "AlertDialog must ignore backdrop clicks"
        );
        assert_eq!(
            bg_hovers.get(),
            0,
            "AlertDialog must occlude hover behind backdrop"
        );
        assert_eq!(
            bg_clicks.get(),
            0,
            "AlertDialog must block background clicks"
        );
        assert_eq!(
            bg_scrolls.get(),
            0,
            "AlertDialog must block background scroll"
        );
    }

    #[gpui_kit::test]
    async fn stacked_modals_use_transparent_scrim_block_parent_and_preserve_light_dark_scrim_parity(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let theme_id = rv_core::ColorThemeId::default();
        let light_alpha = rv_core::ThemeTokens::light(theme_id).scrim.a;
        let dark_alpha = rv_core::ThemeTokens::dark(theme_id).scrim.a;
        assert!((light_alpha - 0.32).abs() < 1e-6);
        assert!((dark_alpha - 0.52).abs() < 1e-6);

        let mut cfg0_light = CdkDialogConfig::new();
        cfg0_light.layer = 0;
        cfg0_light.backdrop_color = Some(hsla(0., 0., 0., light_alpha));
        assert_eq!(
            cfg0_light.backdrop_mode(),
            OverlayBackdropMode::DarkScrim(hsla(0., 0., 0., 0.32))
        );

        let mut cfg0_dark = cfg0_light.clone();
        cfg0_dark.backdrop_color = Some(hsla(0., 0., 0., dark_alpha));
        assert_eq!(
            cfg0_dark.backdrop_mode(),
            OverlayBackdropMode::DarkScrim(hsla(0., 0., 0., 0.52))
        );

        let mut cfg1 = cfg0_light.clone();
        cfg1.layer = 1;
        assert_eq!(cfg1.backdrop_mode(), OverlayBackdropMode::Transparent);

        let (handle, view) = new_harness(cx);
        let (dialog_0, dialog_1, bg_clicks, bg_scrolls, parent_modal_clicks, close_reasons) = view
            .update(cx, |this, _| {
                (
                    this.dialog_0.clone(),
                    this.dialog_1.clone(),
                    Rc::clone(&this.bg_clicks),
                    Rc::clone(&this.bg_scrolls),
                    Rc::clone(&this.parent_modal_clicks),
                    Rc::clone(&this.close_reasons),
                )
            });

        view.update(cx, |this, cx| {
            this.d1_close_on_backdrop_press = false;
            cx.notify();
        });

        // Open layer 0 (light scrim 0.32) + stacked layer 1 (transparent shield).
        cx.update_window(handle, |_, window, cx| {
            dialog_0.open(window, cx);
            dialog_1.open(window, cx);
            window.render_frame(cx);

            let shield0 = window.find(("cdk-dialog-backdrop-shield", 0u64));
            let shield1 = window.find(("cdk-dialog-backdrop-shield", 1u64));
            assert!(shield0.visible());
            assert!(shield1.visible());

            // Layer 1 blocks BOTH background trigger/scroll AND layer 0 modal buttons!
            window.click("d0-btn-a", cx);
            window.click("dialog-bg-trigger", cx);
            window.scroll("dialog-bg-scroll", ScrollDelta::Lines(point(0.0, -3.0)), cx);
            window.render_frame(cx);
        })
        .unwrap();

        assert_eq!(parent_modal_clicks.get(), 0);
        assert_eq!(bg_clicks.get(), 0);
        assert_eq!(bg_scrolls.get(), 0);

        // Dark scrim parity check (0.52) while layer 0 stays open, then backdrop click closes only layer 1.
        view.update(cx, |this, cx| {
            this.use_dark_scrim = true;
            this.d1_close_on_backdrop_press = true;
            cx.notify();
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find(("cdk-dialog-backdrop-shield", 0u64)).visible());

            // Clicking outside layer 1 dismisses ONLY layer 1 and swallows click without touching layer 0!
            window.click_at(
                ("cdk-dialog-backdrop-shield", 1u64),
                point(px(10.), px(10.)),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();

        assert!(!dialog_1.is_open());
        assert!(dialog_0.is_open());
        assert_eq!(
            *close_reasons.borrow(),
            vec![(1, DialogCloseReason::Backdrop)]
        );
    }

    #[gpui_kit::test]
    async fn dialog_focus_trap_escape_can_close_drawer_and_modeless_behave_correctly(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (handle, view) = new_harness(cx);
        let (
            dialog_0,
            trigger_focus,
            btn_a_focus,
            btn_b_focus,
            bg_clicks,
            bg_scrolls,
            drawer_dismisses,
            close_reasons,
        ) = view.update(cx, |this, _| {
            (
                this.dialog_0.clone(),
                this.trigger_focus.clone(),
                this.btn_a_focus.clone(),
                this.btn_b_focus.clone(),
                Rc::clone(&this.bg_clicks),
                Rc::clone(&this.bg_scrolls),
                Rc::clone(&this.drawer_dismisses),
                Rc::clone(&this.close_reasons),
            )
        });

        // Guard Escape via can_close = false first.
        view.update(cx, |this, cx| {
            this.can_close_flag = false;
            cx.notify();
        });

        cx.update_window(handle, |_, window, cx| {
            trigger_focus.focus(window, cx);
            dialog_0.open(window, cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(btn_a_focus.is_focused(window));

            // Tab moves to btn_b and wraps back to btn_a without escaping to trigger_focus.
            window.press("tab", cx);
            window.render_frame(cx);
            assert!(btn_b_focus.is_focused(window));
            window.press("tab", cx);
            window.render_frame(cx);
            assert!(!trigger_focus.is_focused(window));

            // Escape is blocked while can_close == false.
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(dialog_0.is_open());
        })
        .unwrap();

        view.update(cx, |this, cx| {
            this.can_close_flag = true;
            cx.notify();
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.press("escape", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert!(!dialog_0.is_open());
        assert_eq!(
            *close_reasons.borrow(),
            vec![(0, DialogCloseReason::Escape)]
        );
        cx.update_window(handle, |_, window, _| {
            assert!(
                trigger_focus.is_focused(window),
                "focus must restore to origin after Escape close"
            );
        })
        .unwrap();

        // Modeless modality allows clicking background trigger underneath.
        view.update(cx, |this, cx| {
            this.modality = DialogModality::Modeless;
            cx.notify();
        });
        cx.update_window(handle, |_, window, cx| {
            dialog_0.open(window, cx);
            window.render_frame(cx);
            window.click("dialog-bg-trigger", cx);
            window.render_frame(cx);
            dialog_0.force_close(DialogCloseReason::Programmatic, false, window, cx);
        })
        .unwrap();
        assert_eq!(bg_clicks.get(), 1);

        // CdkDrawerBackdrop blocks background clicks + scroll until dismissed.
        view.update(cx, |this, cx| {
            this.drawer_open = true;
            cx.notify();
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.scroll("dialog-bg-scroll", ScrollDelta::Lines(point(0.0, -3.0)), cx);
            window.click("dialog-bg-trigger", cx);
            window.render_frame(cx);
        })
        .unwrap();
        assert_eq!(bg_scrolls.get(), 0);
        assert_eq!(drawer_dismisses.get(), 1);
        assert_eq!(bg_clicks.get(), 1);
    }

    #[gpui_kit::test]
    async fn parent_modal_rerender_does_not_promote_it_over_child_modal_in_focus_trap_stack(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (handle, view) = new_harness(cx);
        let (dialog_0, dialog_1) =
            view.update(cx, |this, _| (this.dialog_0.clone(), this.dialog_1.clone()));

        cx.update_window(handle, |_, window, cx| {
            dialog_0.open(window, cx);
            dialog_1.open(window, cx);
            window.render_frame(cx);

            assert!(
                dialog_0.focus_trap().is_paused(window, cx),
                "parent modal focus trap must be paused while child modal is stacked on top"
            );
            assert!(
                !dialog_1.focus_trap().is_paused(window, cx),
                "child modal focus trap must stay active on top of FocusTrapStack"
            );
        })
        .unwrap();

        // Trigger an independent parent-harness state change so `dialog_0` re-renders
        // while `dialog_1` stays open on top.
        view.update(cx, |this, cx| {
            this.use_dark_scrim = true;
            cx.notify();
        });

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                dialog_0.focus_trap().is_paused(window, cx),
                "re-rendering parent modal must preserve its lower FocusTrapStack position"
            );
            assert!(
                !dialog_1.focus_trap().is_paused(window, cx),
                "child modal must remain topmost/unpaused after parent modal re-renders"
            );
        })
        .unwrap();
    }
}
