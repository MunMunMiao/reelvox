//! Press-state key/pointer wiring and opt-in loading-reveal delay for [`super::BuiltButton`].

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::base::Button as BaseButton;
use gpui_kit::{
    App, ClickEvent, ElementId, FocusHandle, InteractiveElement as _, MouseButton,
    StatefulInteractiveElement as _, Task, Window,
};

use super::ClickHandler;
use rv_ui_kit::interaction::{MonoPressState, PressActivation};

#[derive(Default)]
pub(super) struct LoadingDelayState {
    active: bool,
    started_at: Option<Instant>,
    revealed: bool,
    _task: Option<Task<()>>,
}

pub(super) fn resolve_loading_spinner_visible(
    id: &ElementId,
    loading: bool,
    delay: Duration,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    if !loading {
        let state = window.use_keyed_state((id.clone(), "load-delay"), cx, |_, _| {
            LoadingDelayState::default()
        });
        if state.read(cx).active {
            state.update(cx, |s, _| {
                *s = LoadingDelayState::default();
            });
        }
        return false;
    }
    if delay.is_zero() {
        return true;
    }
    let state = window.use_keyed_state((id.clone(), "load-delay"), cx, |_, _| {
        LoadingDelayState::default()
    });
    let now = cx.background_executor().now();
    let parent_view = window.current_view();
    if !state.read(cx).active {
        let weak = state.downgrade();
        let task = window.spawn(cx, async move |async_cx| {
            async_cx.background_executor().timer(delay).await;
            let _ = async_cx.update(|_, cx| {
                if let Some(entity) = weak.upgrade() {
                    entity.update(cx, |s, _| {
                        if s.active {
                            s.revealed = true;
                        }
                    });
                }
                cx.notify(parent_view);
            });
        });
        state.update(cx, |s, _| {
            s.active = true;
            s.started_at = Some(now);
            s.revealed = false;
            s._task = Some(task);
        });
        return false;
    }
    let started_at = state.read(cx).started_at.unwrap_or(now);
    if now.saturating_duration_since(started_at) >= delay && !state.read(cx).revealed {
        state.update(cx, |s, _| s.revealed = true);
    }
    state.read(cx).revealed
}

pub(super) fn wire_press_handlers(
    mut base: BaseButton,
    press_state: gpui_kit::Entity<MonoPressState>,
    focus_handle: FocusHandle,
    focusable: bool,
    handlers: Vec<ClickHandler>,
) -> BaseButton {
    let fire: Option<ClickHandler> = (!handlers.is_empty()).then(|| {
        let handlers = Rc::new(handlers);
        Rc::new(move |ev: &ClickEvent, window: &mut Window, cx: &mut App| {
            for handler in handlers.iter() {
                handler(ev, window, cx);
            }
        }) as ClickHandler
    });

    if let Some(ref fire) = fire {
        let fire_click = Rc::clone(fire);
        let fire_a11y = Rc::clone(fire);
        base = base
            .on_click(move |ev, window, cx| {
                // When focusable, MonoPressState owns Enter (KeyDown), Space (KeyUp), and Escape cancel;
                // skip GPUI's built-in ClickEvent::Keyboard synthesis to prevent double activation.
                if !focusable || !matches!(ev, ClickEvent::Keyboard(_)) {
                    fire_click(ev, window, cx);
                }
            })
            .on_a11y_action(gpui_kit::accesskit::Action::Click, move |_, window, cx| {
                fire_a11y(&ClickEvent::default(), window, cx);
            });
    }

    let fire_down = fire.clone();
    let fire_up = fire;
    let ps_down = press_state.clone();
    let ps_hover = press_state.clone();
    let ps_up = press_state.clone();
    let ps_up_out = press_state.clone();
    let ps_kd = press_state.clone();
    let ps_ku = press_state;

    let base = base
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            ps_down.update(cx, |s, _| {
                s.on_pointer_down();
            });
            window.refresh();
        })
        .on_hover(move |hovered, window, cx| {
            let changed = ps_hover.update(cx, |s, _| {
                matches!(
                    s.on_pointer_move(*hovered),
                    PressActivation::StateChanged { .. }
                )
            });
            if changed {
                window.refresh();
            }
        })
        .on_mouse_up(MouseButton::Left, move |_, window, cx| {
            ps_up.update(cx, |s, _| {
                s.on_pointer_up(true);
            });
            window.refresh();
        })
        .on_mouse_up_out(MouseButton::Left, move |_, window, cx| {
            ps_up_out.update(cx, |s, _| {
                s.on_pointer_up(false);
            });
            window.refresh();
        });
    if !focusable {
        return base;
    }
    let focus_handle_down = focus_handle.clone();
    base.on_key_down(move |ev, window, cx| {
        if !focus_handle_down.is_focused(window) {
            return;
        }
        let key = ev.keystroke.key.as_str();
        let unmod_activation_key =
            !ev.keystroke.modifiers.modified() && (key == "enter" || key == "space" || key == " ");
        let res = ps_kd.update(cx, |s, _| s.on_key_down(ev));
        match res {
            PressActivation::Activate => {
                window.prevent_default();
                if let Some(ref fire) = fire_down {
                    fire(&ClickEvent::default(), window, cx);
                }
                window.refresh();
            }
            PressActivation::StateChanged { .. } => {
                window.prevent_default();
                window.refresh();
            }
            PressActivation::Cancelled => {
                window.prevent_default();
                cx.stop_propagation();
                window.refresh();
            }
            PressActivation::Ignored => {
                // Keep repeated Space/Enter keydown from triggering `div().on_click`'s fallback.
                if unmod_activation_key {
                    window.prevent_default();
                }
            }
        }
    })
    .on_key_up(move |ev, window, cx| {
        let key = ev.keystroke.key.as_str();
        let currently_focused = focus_handle.is_focused(window);
        let res = ps_ku.update(cx, |s, _| s.on_key_up(ev, currently_focused));
        match res {
            PressActivation::Activate => {
                window.prevent_default();
                if let Some(ref fire) = fire_up {
                    fire(&ClickEvent::default(), window, cx);
                }
                window.refresh();
            }
            PressActivation::Cancelled => {
                window.prevent_default();
                window.refresh();
            }
            _ => {
                if currently_focused
                    && !ev.keystroke.modifiers.modified()
                    && (key == "space" || key == " ")
                {
                    window.prevent_default();
                }
            }
        }
    })
}
