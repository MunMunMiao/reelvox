use gpui_kit::base::ObservedElement;
use gpui_kit::prelude::*;
use gpui_kit::{App, Div, FocusHandle, Keystroke, Stateful, WeakFocusHandle, Window};

#[derive(Clone)]
pub struct FocusScope {
    pub root: FocusHandle,
}

rv_core::impl_debug_non_exhaustive!(FocusScope);

impl FocusScope {
    pub fn new(cx: &App) -> Self {
        Self {
            root: cx.focus_handle(),
        }
    }

    /// Makes `element` the focus trap's root. The caller has already called `.test_support()`
    /// (the `ObservedElement` parameter requires it), so the focus binding registered here is
    /// observed.
    pub fn track(&self, element: ObservedElement<Stateful<Div>>) -> ObservedElement<Stateful<Div>> {
        element
            .track_focus(&self.root)
            .tab_group()
            .key_context("FocusTrap")
    }

    pub fn restore_focus(
        &self,
        origin: Option<WeakFocusHandle>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let dismissed_focus = window.focused(cx);
        if let Some(origin) = origin.and_then(|focus| focus.upgrade())
            && (dismissed_focus.is_none() || self.root.contains_focused(window, cx))
        {
            window.defer(cx, move |window, cx| {
                let focused = window.focused(cx);
                if focused.is_none() || focused == dismissed_focus {
                    origin.focus(window, cx);
                }
            });
        }
    }

    pub fn trap_tab(&self, keystroke: &Keystroke, window: &mut Window, cx: &mut App) {
        let modifiers = keystroke.modifiers;
        if keystroke.key != "tab" || modifiers.control || modifiers.platform || modifiers.alt {
            return;
        }
        let advance = if modifiers.shift {
            Window::focus_prev
        } else {
            Window::focus_next
        };
        let first = window.focused(cx);
        let mut visited = vec![first];
        loop {
            advance(window, cx);
            if self.root.contains_focused(window, cx) {
                break;
            }
            let current = window.focused(cx);
            if visited.contains(&current) {
                self.root.focus(window, cx);
                break;
            }
            visited.push(current);
        }
        cx.stop_propagation();
    }
}
