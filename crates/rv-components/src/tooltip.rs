//! Pure-GPUI themed tooltip view (`Role::Tooltip`) and trigger built on
//! [`gpui_kit::base::Tooltip`] and [`TooltipRegistry`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::actions::Cancel;
use gpui_kit::base::input::Escape as InputEscape;
use gpui_kit::base::{
    ElementExt as _, LogicalStyledExt as _, Placement, StyledExt as _, TestSupportExt as _,
    TestTextExt as _, Tooltip, TooltipRequest,
};
use gpui_kit::{
    AnyElement, AnyView, App, AppContext as _, Bounds, Context, ElementId, EntityId, FocusHandle,
    InteractiveElement as _, IntoElement, KeyDownEvent, KeystrokeEvent, MouseButton, ParentElement,
    Pixels, Render, RenderOnce, SharedString, StatefulInteractiveElement as _, StyleRefinement,
    Styled, Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use rv_core::ElevationLevel;

use crate::MonoKbd;
use rv_ui_kit::cdk::overlay::OverlayRegistry;
use rv_ui_kit::theme::{ShellTheme, TooltipRegistry, metrics};

const DEFAULT_TOOLTIP_OFFSET: Pixels = px(4.);

struct ShellTooltipView {
    text: SharedString,
    shortcut: Option<SharedString>,
}

impl Render for ShellTooltipView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = ShellTheme::global(cx).theme;
        Tooltip::new("shell-tooltip")
            .px(metrics::SPACE_8)
            .py(metrics::SPACE_4)
            .bg(theme.bg_elev)
            .text_color(theme.fg)
            .text_size(metrics::FONT_SIZE_XS)
            .border_1()
            .border_color(theme.border_strong)
            .rounded(metrics::RADIUS_SM)
            .shadow(rv_ui_kit::elevation::elevation_shadows(
                ElevationLevel::Popover,
                &theme,
            ))
            .when_some(self.shortcut.clone(), |this, shortcut| {
                this.flex()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_6)
                    .child(self.text.clone().test_text(self.text.clone()))
                    .child(MonoKbd::from_label(shortcut, theme))
            })
            .when(self.shortcut.is_none(), |this| {
                this.child(self.text.clone().test_text(self.text.clone()))
            })
    }
}

/// Builds a pure-GPUI themed tooltip view (`Role::Tooltip`) without `gpui-component`.
pub fn build_shell_tooltip(text: impl Into<SharedString>, cx: &mut App) -> AnyView {
    build_shell_tooltip_with_shortcut(text, "", cx)
}

/// Builds a pure-GPUI themed tooltip view (`Role::Tooltip`) with an optional trailing
/// [`MonoKbd`] shortcut keycap pill.
pub fn build_shell_tooltip_with_shortcut(
    text: impl Into<SharedString>,
    shortcut_label: impl Into<SharedString>,
    cx: &mut App,
) -> AnyView {
    let text = text.into();
    let shortcut_label = shortcut_label.into();
    let shortcut = (!shortcut_label.is_empty()).then_some(shortcut_label);
    cx.new(|_| ShellTooltipView { text, shortcut }).into()
}

#[derive(Clone)]
struct TriggerConfig {
    text: SharedString,
    shortcut: Option<SharedString>,
    placement: Option<Placement>,
    offset: Pixels,
    show_delay: Option<Duration>,
    disabled: bool,
    occluded: bool,
}

struct TooltipTriggerState {
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    visible: Rc<Cell<bool>>,
    hovered: Rc<Cell<bool>>,
    focus_shown: Rc<Cell<bool>>,
    focus_pending: Rc<Cell<bool>>,
    was_focused: bool,
    config: Rc<RefCell<TriggerConfig>>,
    owned_focus: FocusHandle,
    watched_focus: Option<FocusHandle>,
    _focus_subs: Vec<Subscription>,
    watched_overlay: Option<EntityId>,
    _overlay_sub: Option<Subscription>,
    _escape_sub: Subscription,
}

fn make_request(
    bounds: Bounds<Pixels>,
    config: &TriggerConfig,
    visible: &Rc<Cell<bool>>,
) -> TooltipRequest {
    let text = config.text.clone();
    let shortcut = config.shortcut.clone().unwrap_or_default();
    let visible_flag = Rc::clone(visible);
    let mut req = TooltipRequest::new(bounds, move |window, cx| {
        visible_flag.set(true);
        let flag = Rc::clone(&visible_flag);
        OverlayRegistry::mark_active_tooltip_visible(window, &flag, cx);
        build_shell_tooltip_with_shortcut(text.clone(), shortcut.clone(), cx)
    })
    .with_offset(config.offset);
    if let Some(placement) = config.placement {
        req = req.with_placement(placement);
    }
    if let Some(delay) = config.show_delay {
        req = req.with_show_delay(delay);
    }
    req
}

/// Interactive tooltip host wrapping child content with `TooltipRegistry` hover,
/// `focus-visible` keyboard reveal, `Escape` instant dismiss, and automatic fallback to
/// native `.tooltip(...)` in bare test windows without `Root`.
#[derive(IntoElement)]
pub struct MonoTooltipTrigger {
    id: ElementId,
    text: SharedString,
    shortcut: Option<SharedString>,
    placement: Option<Placement>,
    offset: Pixels,
    show_delay: Option<Duration>,
    disabled: bool,
    focus_handle: Option<FocusHandle>,
    focusable: bool,
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl_debug_non_exhaustive!(MonoTooltipTrigger, id, text, placement, disabled);

impl MonoTooltipTrigger {
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            shortcut: None,
            placement: None,
            offset: DEFAULT_TOOLTIP_OFFSET,
            show_delay: None,
            disabled: false,
            focus_handle: None,
            focusable: false,
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }

    builder_setters! {
        opt_into shortcut: SharedString;
        opt placement: Placement;
        offset: Pixels;
        opt show_delay: Duration;
        disabled: bool;
        /// Observes an existing focus handle (typically on a child control) for keyboard
        /// `focus-visible` tooltip reveal without claiming `.track_focus` on this wrapper.
        opt focus_handle: FocusHandle;
        /// Allocates and tracks an internal focus handle when `focus_handle` is omitted.
        focusable: bool;
    }
}

impl_styled!(MonoTooltipTrigger);
impl_parent_element!(MonoTooltipTrigger);

impl RenderOnce for MonoTooltipTrigger {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let overlay = TooltipRegistry::overlay(window, cx);
        let occluded = OverlayRegistry::is_scope_occluded_by_modal(window, cx);
        let disabled = self.disabled || self.text.is_empty();
        let config_now = TriggerConfig {
            text: self.text.clone(),
            shortcut: self.shortcut.clone(),
            placement: self.placement,
            offset: self.offset,
            show_delay: self.show_delay,
            disabled,
            occluded,
        };

        let watch_external = self.focus_handle.clone();
        let focusable = self.focusable;
        let state = window.use_keyed_state(
            SharedString::from(format!("mono-tooltip-trigger:{:?}", self.id)),
            cx,
            |window, cx| {
                let visible = Rc::new(Cell::new(false));
                let esc_visible = Rc::clone(&visible);
                let target_window = window.window_handle();
                let escape_sub =
                    cx.intercept_keystrokes(move |event: &KeystrokeEvent, window, cx| {
                        if window.window_handle() == target_window
                            && event.keystroke.key.as_str() == "escape"
                            && esc_visible.get()
                            && TooltipRegistry::hide(window, cx)
                        {
                            esc_visible.set(false);
                            cx.stop_propagation();
                        }
                    });
                TooltipTriggerState {
                    bounds: Rc::new(Cell::new(None)),
                    visible,
                    hovered: Rc::new(Cell::new(false)),
                    focus_shown: Rc::new(Cell::new(false)),
                    focus_pending: Rc::new(Cell::new(false)),
                    was_focused: false,
                    config: Rc::new(RefCell::new(config_now.clone())),
                    owned_focus: cx.focus_handle().tab_stop(focusable),
                    watched_focus: None,
                    _focus_subs: Vec::new(),
                    watched_overlay: None,
                    _overlay_sub: None,
                    _escape_sub: escape_sub,
                }
            },
        );

        let (
            bounds_cell,
            visible_cell,
            hovered_cell,
            focus_shown_cell,
            focus_pending_cell,
            owned_focus,
            config_cell,
        ) = state.update(cx, |s, cx| {
            *s.config.borrow_mut() = config_now;

            let next_overlay_id = overlay.as_ref().map(|e| e.entity_id());
            if s.watched_overlay != next_overlay_id {
                s.watched_overlay = next_overlay_id;
                s._overlay_sub = overlay.as_ref().map(|ov| {
                    let visible = Rc::clone(&s.visible);
                    cx.observe(ov, move |_, _, _| {
                        visible.set(false);
                    })
                });
            }

            let target_focus = watch_external
                .clone()
                .or_else(|| focusable.then(|| s.owned_focus.clone()));
            if s.watched_focus != target_focus {
                s.watched_focus = target_focus.clone();
                s._focus_subs.clear();
                if let Some(handle) = target_focus {
                    let config_in = Rc::clone(&s.config);
                    let bounds_in = Rc::clone(&s.bounds);
                    let visible_in = Rc::clone(&s.visible);
                    let focus_shown_in = Rc::clone(&s.focus_shown);
                    let focus_pending_in = Rc::clone(&s.focus_pending);
                    let handle_in = handle.clone();
                    let in_sub = window.on_focus_in(&handle, cx, move |window, cx| {
                        let cfg = config_in.borrow().clone();
                        if cfg.disabled
                            || cfg.occluded
                            || !window.last_input_was_keyboard()
                            || focus_shown_in.get()
                        {
                            return;
                        }
                        if let Some(bounds) = bounds_in.get() {
                            focus_pending_in.set(false);
                            focus_shown_in.set(true);
                            let req = make_request(bounds, &cfg, &visible_in);
                            TooltipRegistry::request_show(req, window, cx);
                        } else {
                            focus_pending_in.set(true);
                        }
                    });

                    let config_key = Rc::clone(&s.config);
                    let bounds_key = Rc::clone(&s.bounds);
                    let visible_key = Rc::clone(&s.visible);
                    let focus_shown_key = Rc::clone(&s.focus_shown);
                    let focus_pending_key = Rc::clone(&s.focus_pending);
                    let hovered_key = Rc::clone(&s.hovered);
                    let target_win = window.window_handle();
                    let key_sub = cx.observe_keystrokes(move |_, _, window, cx| {
                        if window.window_handle() != target_win {
                            return;
                        }
                        let now_focused = handle_in.is_focused(window);
                        if now_focused && window.last_input_was_keyboard() {
                            let cfg = config_key.borrow().clone();
                            if !cfg.disabled && !cfg.occluded && !focus_shown_key.get() {
                                if let Some(bounds) = bounds_key.get() {
                                    focus_pending_key.set(false);
                                    focus_shown_key.set(true);
                                    let req = make_request(bounds, &cfg, &visible_key);
                                    TooltipRegistry::request_show(req, window, cx);
                                } else {
                                    focus_pending_key.set(true);
                                }
                            }
                        } else if !now_focused {
                            focus_pending_key.set(false);
                            if focus_shown_key.replace(false) && !hovered_key.get() {
                                TooltipRegistry::request_hide(window, cx);
                            }
                        }
                    });

                    let hovered_out = Rc::clone(&s.hovered);
                    let focus_shown_out = Rc::clone(&s.focus_shown);
                    let focus_pending_out = Rc::clone(&s.focus_pending);
                    let out_sub = window.on_focus_out(&handle, cx, move |_, window, cx| {
                        focus_pending_out.set(false);
                        if focus_shown_out.replace(false) && !hovered_out.get() {
                            TooltipRegistry::request_hide(window, cx);
                        }
                    });
                    s._focus_subs.push(in_sub);
                    s._focus_subs.push(out_sub);
                    s._focus_subs.push(key_sub);
                }
            }

            // Also track focus transitions synchronously across renders because `window.on_focus_in`
            // activates inside `cx.defer` and misses Tab presses queued in the same update block.
            let is_focused = s
                .watched_focus
                .as_ref()
                .is_some_and(|handle| handle.is_focused(window));
            if is_focused && !s.was_focused && !s.focus_shown.get() {
                let cfg = s.config.borrow().clone();
                if !cfg.disabled && !cfg.occluded && window.last_input_was_keyboard() {
                    if let Some(bounds) = s.bounds.get() {
                        s.focus_pending.set(false);
                        s.focus_shown.set(true);
                        let req = make_request(bounds, &cfg, &s.visible);
                        window.defer(cx, move |window, cx| {
                            TooltipRegistry::request_show(req, window, cx);
                        });
                    } else {
                        s.focus_pending.set(true);
                    }
                }
            } else if !is_focused && s.was_focused {
                s.focus_pending.set(false);
                if s.focus_shown.replace(false) && !s.hovered.get() {
                    window.defer(cx, |window, cx| {
                        TooltipRegistry::request_hide(window, cx);
                    });
                }
            }
            s.was_focused = is_focused;

            if (disabled || occluded) && (s.visible.get() || s.hovered.get() || s.focus_shown.get())
            {
                s.hovered.set(false);
                s.focus_shown.set(false);
                s.focus_pending.set(false);
                if s.visible.replace(false) {
                    window.defer(cx, |window, cx| {
                        TooltipRegistry::hide(window, cx);
                    });
                }
            }

            (
                Rc::clone(&s.bounds),
                Rc::clone(&s.visible),
                Rc::clone(&s.hovered),
                Rc::clone(&s.focus_shown),
                Rc::clone(&s.focus_pending),
                s.owned_focus.clone(),
                Rc::clone(&s.config),
            )
        });

        let has_overlay = overlay.is_some();
        let track_owned = focusable && self.focus_handle.is_none();
        let host = div()
            .id(self.id)
            .test_support()
            .when(track_owned, |this| this.track_focus(&owned_focus))
            .refine_style(&self.style)
            .children(self.children);

        if disabled {
            return host.into_any_element();
        }

        if !has_overlay {
            let text = self.text;
            let shortcut = self.shortcut.unwrap_or_default();
            return host
                .tooltip(move |_, cx| {
                    build_shell_tooltip_with_shortcut(text.clone(), shortcut.clone(), cx)
                })
                .into_any_element();
        }

        let prepaint_bounds = Rc::clone(&bounds_cell);
        let prepaint_pending = Rc::clone(&focus_pending_cell);
        let prepaint_shown = Rc::clone(&focus_shown_cell);
        let prepaint_visible = Rc::clone(&visible_cell);
        let prepaint_cfg = Rc::clone(&config_cell);

        let hover_bounds = Rc::clone(&bounds_cell);
        let hover_flag = Rc::clone(&hovered_cell);
        let hover_focus_shown = Rc::clone(&focus_shown_cell);
        let hover_visible = Rc::clone(&visible_cell);
        let hover_cfg = Rc::clone(&config_cell);

        let down_visible = Rc::clone(&visible_cell);
        let down_hovered = Rc::clone(&hovered_cell);
        let down_focus = Rc::clone(&focus_shown_cell);

        let cap_visible = Rc::clone(&visible_cell);
        let cancel_visible = Rc::clone(&visible_cell);
        let input_esc_visible = Rc::clone(&visible_cell);

        host.on_prepaint(move |bounds, window, cx| {
            prepaint_bounds.set(Some(bounds));
            if prepaint_pending.replace(false) {
                let cfg = prepaint_cfg.borrow().clone();
                if !cfg.disabled && !cfg.occluded && window.last_input_was_keyboard() {
                    prepaint_shown.set(true);
                    let visible = Rc::clone(&prepaint_visible);
                    window.defer(cx, move |window, cx| {
                        let req = make_request(bounds, &cfg, &visible);
                        TooltipRegistry::request_show(req, window, cx);
                    });
                }
            }
        })
        .on_hover(move |&is_hovered, window, cx| {
            hover_flag.set(is_hovered);
            let cfg = hover_cfg.borrow().clone();
            if is_hovered {
                if !cfg.disabled
                    && !cfg.occluded
                    && let Some(bounds) = hover_bounds.get()
                {
                    let req = make_request(bounds, &cfg, &hover_visible);
                    TooltipRegistry::request_show(req, window, cx);
                }
            } else if !hover_focus_shown.get() {
                TooltipRegistry::request_hide(window, cx);
            }
        })
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            down_hovered.set(false);
            down_focus.set(false);
            if down_visible.replace(false) {
                TooltipRegistry::hide(window, cx);
            }
        })
        .capture_key_down(move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape"
                && cap_visible.get()
                && TooltipRegistry::hide(window, cx)
            {
                cap_visible.set(false);
                cx.stop_propagation();
            }
        })
        .capture_action(move |_: &Cancel, window, cx| {
            if cancel_visible.get() && TooltipRegistry::hide(window, cx) {
                cancel_visible.set(false);
                cx.stop_propagation();
            }
        })
        .capture_action(move |_: &InputEscape, window, cx| {
            if input_esc_visible.get() && TooltipRegistry::hide(window, cx) {
                input_esc_visible.set(false);
                cx.stop_propagation();
            }
        })
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;

    struct TriggerHarness {
        first_focus: FocusHandle,
        second_focus: FocusHandle,
        theme: rv_ui_kit::theme::MonoTheme,
    }

    impl Render for TriggerHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("tip-harness-root")
                .test_support()
                .size_full()
                .flex()
                .items_start()
                .gap(metrics::SPACE_12)
                .p(metrics::SPACE_16)
                .child(
                    MonoTooltipTrigger::new("tip-first", "Play Track")
                        .shortcut("Space")
                        .focus_handle(self.first_focus.clone())
                        .child(
                            div()
                                .id("tip-first-inner")
                                .test_support()
                                .track_focus(&self.first_focus)
                                .tab_stop(true)
                                .w(px(80.))
                                .h(px(28.))
                                .bg(self.theme.surface_button)
                                .child("Play"),
                        ),
                )
                .child(
                    MonoTooltipTrigger::new("tip-second", "Next Track")
                        .focus_handle(self.second_focus.clone())
                        .child(
                            div()
                                .id("tip-second-inner")
                                .test_support()
                                .track_focus(&self.second_focus)
                                .tab_stop(true)
                                .w(px(80.))
                                .h(px(28.))
                                .bg(self.theme.surface_button)
                                .child("Next"),
                        ),
                )
        }
    }

    fn init_tip_test(cx: &mut TestAppContext) {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
    }

    #[gpui_kit::test]
    fn tooltip_trigger_warms_500ms_skips_300ms_and_dismisses_instantly_on_escape(
        cx: &mut TestAppContext,
    ) {
        init_tip_test(cx);
        let theme = rv_ui_kit::theme::MonoTheme::resolve(
            ColorThemeId::ArchivalStone,
            ThemePreference::Dark,
            true,
        );
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(400.), px(200.))),
            |_, cx| {
                cx.new(|cx| TriggerHarness {
                    first_focus: cx.focus_handle().tab_stop(true),
                    second_focus: cx.focus_handle().tab_stop(true),
                    theme,
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.hover("tip-first", cx);
            window.render_frame(cx);
            assert!(TooltipRegistry::overlay(window, cx).is_some());
            assert!(
                !texts(window)
                    .iter()
                    .any(|t| t.visible() && t.text() == "Play Track")
            );
        })
        .unwrap();

        // Still hidden at 400 ms (before 500 ms warmup).
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                !texts(window)
                    .iter()
                    .any(|t| t.visible() && t.text() == "Play Track")
            );
        })
        .unwrap();

        // Visible past 500 ms warmup, rendering both label and MonoKbd shortcut pill.
        cx.executor().advance_clock(Duration::from_millis(120));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let painted = texts(window);
            assert!(
                painted
                    .iter()
                    .any(|t| t.visible() && t.text() == "Play Track")
            );
            assert!(painted.iter().any(|t| t.visible() && t.text() == "Space"));
        })
        .unwrap();

        // Leaving enters 300 ms grace; moving to second trigger opens immediately without 500 ms delay.
        cx.update_window(window, |_, window, cx| {
            window.hover("tip-harness-root", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.hover("tip-second", cx);
            window.render_frame(cx);
            assert!(
                texts(window)
                    .iter()
                    .any(|t| t.visible() && t.text() == "Next Track"),
                "skip-delay window should switch tooltips immediately"
            );
            // Escape dismisses tooltip immediately.
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(
                !texts(window)
                    .iter()
                    .any(|t| t.visible() && t.text() == "Next Track")
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn tooltip_trigger_shows_on_keyboard_focus_visible_and_falls_back_without_root(
        cx: &mut TestAppContext,
    ) {
        init_tip_test(cx);
        let theme = rv_ui_kit::theme::MonoTheme::resolve(
            ColorThemeId::ArchivalStone,
            ThemePreference::Dark,
            true,
        );
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(400.), px(200.))),
            |_, cx| {
                cx.new(|cx| TriggerHarness {
                    first_focus: cx.focus_handle().tab_stop(true),
                    second_focus: cx.focus_handle().tab_stop(true),
                    theme,
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            // Tab keyboard focus triggers focus-visible tooltip after warmup.
            window.press("tab", cx);
            window.render_frame(cx);
            assert_eq!(window.find("tip-first-inner").focused(), Some(true));
        })
        .unwrap();
        cx.executor()
            .advance_clock(rv_ui_kit::motion::dur_tooltip_warmup() + Duration::from_millis(10));
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                texts(window)
                    .iter()
                    .any(|t| t.visible() && t.text() == "Play Track")
            );
            // Escape while focused clears tooltip immediately.
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(
                !texts(window)
                    .iter()
                    .any(|t| t.visible() && t.text() == "Play Track")
            );
        })
        .unwrap();
        let _ = entity;

        // Headless test window opened WITHOUT Root falls back cleanly to GPUI `.tooltip(...)`.
        let bare = cx.open_window(size(px(300.), px(160.)), |_, cx| TriggerHarness {
            first_focus: cx.focus_handle().tab_stop(true),
            second_focus: cx.focus_handle().tab_stop(true),
            theme,
        });
        cx.update_window(bare.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(TooltipRegistry::overlay(window, cx).is_none());
            window.hover("tip-first", cx);
            window.render_frame(cx);
        })
        .unwrap();
    }
}
