//! Window-local ownership and dismissal of background overlays beneath modals.

use super::focus_scope::FocusScope;
use crate::theme::{MonoTheme, metrics};
use gpui_kit::base::actions::Cancel;
use gpui_kit::base::input::Escape as InputEscape;
use gpui_kit::base::{DeferredPopover, GlobalState};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::{
    AnyElement, App, Bounds, Context, Deferred, DismissEvent, Element, ElementId, FocusHandle,
    Global, GlobalElementId, InspectorElementId, InteractiveElement, KeyDownEvent, LayoutId,
    MouseButton, Pixels, Styled, WeakEntity, WeakFocusHandle, Window, WindowId,
};
use rv_core::ElevationLevel;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

/// Mirrors `gpui-base`'s `ExtendBeyondWindow`: lets deferred popup layers render
/// past window bounds on `gpui-fast` while staying a no-op on `gpui-pre`.
pub(crate) trait ExtendBeyondWindow {
    fn extend_beyond_window(self) -> Self;
}

impl ExtendBeyondWindow for Deferred {
    #[cfg(feature = "gpui-fast")]
    fn extend_beyond_window(self) -> Self {
        self.beyond_window()
    }

    #[cfg(not(feature = "gpui-fast"))]
    fn extend_beyond_window(self) -> Self {
        self
    }
}

/// Available beyond-window screen bounds in window coordinates while prepainting a
/// `.beyond_window()` deferred layer on `gpui-fast`, or `None` when in-window / `gpui-pre`.
#[cfg(feature = "gpui-fast")]
pub(crate) fn beyond_window_area(window: &Window) -> Option<Bounds<Pixels>> {
    window.beyond_window_area()
}

#[cfg(not(feature = "gpui-fast"))]
pub(crate) fn beyond_window_area(_: &Window) -> Option<Bounds<Pixels>> {
    None
}

type Dismisser = Rc<dyn Fn(&mut Window, &mut App)>;

pub(crate) struct ActiveModalToken(Rc<()>);
pub(crate) struct ActivePopupToken(Rc<()>);
pub(crate) struct BackgroundPopoverToken(Rc<()>);

#[derive(Default)]
pub(crate) struct OverlayLayerRegistry {
    active_modals: HashMap<WindowId, Vec<Weak<()>>>,
    active_popups: HashMap<WindowId, Vec<Weak<()>>>,
    background_dismissers: HashMap<WindowId, Vec<(Weak<()>, Dismisser)>>,
    background_popup_menus: HashMap<WindowId, Vec<WeakEntity<PopupMenu>>>,
    open_dropdown_menus: HashMap<WindowId, HashSet<ElementId>>,
    menu_close_epochs: HashMap<WindowId, u64>,
    modal_render_depth: Cell<usize>,
}

impl Global for OverlayLayerRegistry {}

impl OverlayLayerRegistry {
    fn ensure(cx: &mut App) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
        }
    }

    pub(crate) fn is_inside_modal_scope(cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|r| r.modal_render_depth.get() > 0)
    }

    pub(crate) fn menu_close_epoch(window: &Window, cx: &App) -> u64 {
        cx.try_global::<Self>()
            .and_then(|r| r.menu_close_epochs.get(&window.window_handle().window_id()))
            .copied()
            .unwrap_or(0)
    }

    pub(crate) fn bump_menu_close_epoch(window: &Window, cx: &mut App) {
        Self::ensure(cx);
        let entry = cx
            .global_mut::<Self>()
            .menu_close_epochs
            .entry(window.window_handle().window_id())
            .or_insert(0);
        *entry = entry.wrapping_add(1);
    }

    fn has_live(map: &HashMap<WindowId, Vec<Weak<()>>>, window: &Window) -> bool {
        map.get(&window.window_handle().window_id())
            .is_some_and(|tokens| tokens.iter().any(|t| t.strong_count() > 0))
    }

    fn push_live(map: &mut HashMap<WindowId, Vec<Weak<()>>>, window: &Window, rc: &Rc<()>) {
        let tokens = map.entry(window.window_handle().window_id()).or_default();
        tokens.retain(|t| t.strong_count() > 0);
        tokens.push(Rc::downgrade(rc));
    }

    fn prune_map<T>(map: &mut HashMap<WindowId, Vec<T>>, live: impl Fn(&T) -> bool) {
        map.retain(|_, items| {
            items.retain(&live);
            !items.is_empty()
        });
    }

    pub(crate) fn has_active_modal(window: &Window, cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|r| Self::has_live(&r.active_modals, window))
    }

    pub(crate) fn has_active_popup(window: &Window, cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|r| Self::has_live(&r.active_popups, window))
    }

    pub(crate) fn register_modal(window: &Window, cx: &mut App) -> ActiveModalToken {
        Self::ensure(cx);
        let token = ActiveModalToken(Rc::new(()));
        Self::push_live(&mut cx.global_mut::<Self>().active_modals, window, &token.0);
        token
    }

    pub(crate) fn register_popup(window: &Window, cx: &mut App) -> ActivePopupToken {
        Self::ensure(cx);
        let token = ActivePopupToken(Rc::new(()));
        Self::push_live(&mut cx.global_mut::<Self>().active_popups, window, &token.0);
        token
    }

    /// Records that a popup painted into the current frame; automatically clears
    /// on the next frame when GPUI drops the previous frame's mouse listeners.
    pub(crate) fn mark_popup_painted(window: &mut Window, cx: &mut App) {
        let token = Self::register_popup(window, cx);
        window.on_mouse_event(move |_: &gpui_kit::MouseDownEvent, _, _, _| {
            let _ = &token;
        });
    }

    pub(crate) fn register_background_dismisser(
        window: &Window,
        dismiss: Dismisser,
        cx: &mut App,
    ) -> BackgroundPopoverToken {
        Self::ensure(cx);
        let token = BackgroundPopoverToken(Rc::new(()));
        let callbacks = cx
            .global_mut::<Self>()
            .background_dismissers
            .entry(window.window_handle().window_id())
            .or_default();
        callbacks.retain(|(token, _)| token.strong_count() > 0);
        callbacks.push((Rc::downgrade(&token.0), dismiss));
        token
    }

    pub(crate) fn register_background_popup_menu(
        window: &Window,
        menu: WeakEntity<PopupMenu>,
        cx: &mut App,
    ) {
        if Self::is_inside_modal_scope(cx) {
            return;
        }
        Self::ensure(cx);
        let menus = cx
            .global_mut::<Self>()
            .background_popup_menus
            .entry(window.window_handle().window_id())
            .or_default();
        menus.retain(|menu| menu.upgrade().is_some());
        menus.push(menu);
    }

    pub(crate) fn set_dropdown_menu_open(window: &Window, id: ElementId, open: bool, cx: &mut App) {
        Self::ensure(cx);
        let entry = cx
            .global_mut::<Self>()
            .open_dropdown_menus
            .entry(window.window_handle().window_id())
            .or_default();
        if open {
            entry.insert(id);
        } else {
            entry.remove(&id);
        }
    }

    pub(crate) fn has_open_dropdown_menu(window: &Window, cx: &App) -> bool {
        cx.try_global::<Self>()
            .and_then(|r| {
                r.open_dropdown_menus
                    .get(&window.window_handle().window_id())
            })
            .is_some_and(|open| !open.is_empty())
    }

    pub(crate) fn dismiss_background_overlays(window: &mut Window, cx: &mut App) {
        Self::ensure(cx);
        let id = window.window_handle().window_id();
        let registry = cx.global_mut::<Self>();
        Self::prune_map(&mut registry.active_modals, |t| t.strong_count() > 0);
        Self::prune_map(&mut registry.active_popups, |t| t.strong_count() > 0);
        Self::prune_map(&mut registry.background_dismissers, |(t, _)| {
            t.strong_count() > 0
        });
        Self::prune_map(&mut registry.background_popup_menus, |m| {
            m.upgrade().is_some()
        });
        let callbacks = registry
            .background_dismissers
            .remove(&id)
            .unwrap_or_default();
        let menus = registry
            .background_popup_menus
            .remove(&id)
            .unwrap_or_default();
        registry.open_dropdown_menus.remove(&id);
        // A modal can open while its originating view is still borrowed.
        window.defer(cx, move |window, cx| {
            for (_, dismiss) in callbacks {
                dismiss(window, cx);
            }
            for menu in menus {
                let _ = menu.update(cx, |_, cx| cx.emit(DismissEvent));
            }
        });
    }
}

pub fn dismiss_popup_menu_on_modal(window: &Window, cx: &mut Context<PopupMenu>) {
    OverlayLayerRegistry::register_background_popup_menu(window, cx.entity().downgrade(), cx);
}

/// Whether any shell `ContextPopup` or `AnchoredPopover` is currently open in `window`.
pub fn has_active_popup(window: &Window, cx: &App) -> bool {
    OverlayLayerRegistry::has_active_popup(window, cx)
}

/// Whether any modal dialog layer is currently active in `window`.
pub fn has_active_modal(window: &Window, cx: &App) -> bool {
    OverlayLayerRegistry::has_active_modal(window, cx)
}

pub(crate) struct ModalScopeElement(AnyElement);

impl ModalScopeElement {
    pub(crate) fn new(child: AnyElement) -> Self {
        Self(child)
    }

    fn with_depth<R>(cx: &mut App, run: impl FnOnce(&mut App) -> R) -> R {
        OverlayLayerRegistry::ensure(cx);
        let depth = &cx.global::<OverlayLayerRegistry>().modal_render_depth;
        depth.set(depth.get() + 1);
        let out = run(cx);
        let depth = &cx.global::<OverlayLayerRegistry>().modal_render_depth;
        depth.set(depth.get().saturating_sub(1));
        out
    }
}

impl Element for ModalScopeElement {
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
            Self::with_depth(cx, |cx| self.0.request_layout(window, cx)),
            (),
        )
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        Self::with_depth(cx, |cx| self.0.prepaint(window, cx));
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0.paint(window, cx);
    }
}

/// Shared focus, occlusion, deferred-popover, and background-dismisser lifecycle state for
/// [`super::anchored_popover::AnchoredPopover`] and [`super::context_popup::ContextPopup`].
pub(crate) struct PopupOverlayState {
    pub(crate) scope: FocusScope,
    pub(crate) origin: Option<WeakFocusHandle>,
    pub(crate) was_open: bool,
    pub(crate) deferred_token: Option<DeferredPopover>,
    pub(crate) bg_token: Option<BackgroundPopoverToken>,
}

impl PopupOverlayState {
    pub(crate) fn new(cx: &mut App) -> Self {
        Self {
            scope: FocusScope::new(cx),
            origin: None,
            was_open: false,
            deferred_token: None,
            bg_token: None,
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "shared open/close/occlusion lifecycle sync for anchored and context popups"
    )]
    pub(crate) fn sync(
        &mut self,
        open: bool,
        occluded: bool,
        custom_focus: Option<&FocusHandle>,
        initial_focus: Option<&FocusHandle>,
        auto_focus: bool,
        restore_focus_on_close: bool,
        bump_close_epoch: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> FocusScope {
        let scope = custom_focus
            .cloned()
            .map(|root| FocusScope { root })
            .unwrap_or_else(|| self.scope.clone());
        if occluded {
            self.origin = None;
        }
        if open && !occluded {
            if self.deferred_token.is_none() && cx.has_global::<GlobalState>() {
                self.deferred_token = Some(GlobalState::register_deferred_popover(cx));
            }
        } else {
            self.deferred_token = None;
            self.bg_token = None;
        }
        if open && !occluded && !self.was_open && auto_focus {
            self.origin = window.focused(cx).map(|h| h.downgrade());
            let target = initial_focus.unwrap_or(&scope.root);
            target.focus(window, cx);
        } else if !open && self.was_open {
            if bump_close_epoch {
                OverlayLayerRegistry::bump_menu_close_epoch(window, cx);
            }
            if auto_focus && restore_focus_on_close {
                scope.restore_focus(self.origin.take(), window, cx);
            }
        }
        self.was_open = open && !occluded;
        scope
    }

    pub(crate) fn reset_closed(&mut self) -> Option<WeakFocusHandle> {
        self.deferred_token = None;
        self.bg_token = None;
        self.was_open = false;
        self.origin.take()
    }
}

pub(crate) fn apply_popup_surface_chrome<E: Styled>(el: E, theme: &MonoTheme) -> E {
    el.gap(metrics::SPACE_2)
        .p(metrics::SPACE_4)
        .bg(theme.bg_elev)
        .border_1()
        .border_color(theme.border_strong)
        .rounded(metrics::RADIUS_XL)
        .shadow(crate::elevation::elevation_shadows(
            ElevationLevel::Popover,
            theme,
        ))
}

pub(crate) type PopupKeyDownHandler = Rc<dyn Fn(&KeyDownEvent, &mut Window, &mut App)>;
pub(crate) type PopupCloseHandler = Rc<dyn Fn(&mut Window, &mut App)>;

pub(crate) fn attach_popup_key_handlers<E: InteractiveElement>(
    el: E,
    key_scope: FocusScope,
    trap_tab: bool,
    close_on_escape: bool,
    capture_escape: bool,
    skip_escape_if_dropdown_open: bool,
    on_key_down: Option<PopupKeyDownHandler>,
    on_escape_close: PopupCloseHandler,
) -> E {
    let action_close = Rc::clone(&on_escape_close);
    let cancel_close = Rc::clone(&on_escape_close);
    el.on_mouse_down(MouseButton::Left, |_, _, cx| {
        cx.stop_propagation();
    })
    .capture_key_down(move |event, window, cx| {
        if trap_tab {
            key_scope.trap_tab(&event.keystroke, window, cx);
        }
        if let Some(extra) = &on_key_down {
            extra(event, window, cx);
        }
        if capture_escape
            && close_on_escape
            && event.keystroke.key == "escape"
            && (!skip_escape_if_dropdown_open
                || !OverlayLayerRegistry::has_open_dropdown_menu(window, cx))
        {
            on_escape_close(window, cx);
            cx.stop_propagation();
        }
    })
    .on_action(move |_: &InputEscape, window, cx| {
        if close_on_escape {
            action_close(window, cx);
            cx.stop_propagation();
        }
    })
    .on_action(move |_: &Cancel, window, cx| {
        if close_on_escape {
            cancel_close(window, cx);
            cx.stop_propagation();
        }
    })
}

pub(crate) struct BackgroundOverlayGate {
    in_modal: bool,
    child: AnyElement,
}

impl BackgroundOverlayGate {
    pub(crate) fn new(in_modal: bool, child: AnyElement) -> Self {
        Self { in_modal, child }
    }
}

impl Element for BackgroundOverlayGate {
    type RequestLayoutState = ();
    type PrepaintState = bool;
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
        (self.child.request_layout(window, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        if !self.in_modal && OverlayLayerRegistry::has_active_modal(window, cx) {
            return false;
        }
        self.child.prepaint(window, cx);
        true
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        visible: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if *visible {
            OverlayLayerRegistry::mark_popup_painted(window, cx);
            self.child.paint(window, cx);
        }
    }
}
