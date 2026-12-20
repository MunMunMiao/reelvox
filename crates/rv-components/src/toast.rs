//! Toast stack at the bottom end of each window.

use crate::{ControlSize, MonoButton, MonoButtonVariant};
use gpui_kit::base::{
    LayoutDirection, LogicalStyledExt, TestSupportExt, TestTextExt, ToastStack as BaseToastStack,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Div, Element, ElementId, FocusHandle, GlobalElementId, InspectorElementId, IntoElement,
    KeyDownEvent, LayoutId, MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    RenderOnce, SharedString, Stateful, Window, accesskit, div, px,
};
use rv_core::ElevationLevel;
use rv_ui_kit::cdk::drag_drop::WindowDragCapture;
use rv_ui_kit::cdk::portal::ElementPortal;
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::interaction::is_editable_context;
use rv_ui_kit::theme::{MonoTheme, metrics, tabular_font_features};
use std::cell::Cell;
use std::fmt;
use std::rc::Rc;
use std::time::Instant;

pub use gpui_kit::base::{ToastMotion, ToastStackState, ToastTransitionStatus};

/// Toast stack width: wide enough for a short sentence, narrow enough to stay a toast.
const TOAST_MAX_W: gpui_kit::Pixels = px(360.);

/// Toast row minimum width inside the fixed stack width.
const TOAST_MIN_W: gpui_kit::Pixels = px(220.);
const SWIPE_DISMISS_PX: Pixels = px(45.);
const SWIPE_VELOCITY_PX_MS: f32 = 0.11;
const SWIPE_MIN_FLICK_PX: Pixels = px(16.);
const EXIT_SLIDE_PX: Pixels = px(16.);

/// Motion for the stack: `dur_base` enter/reflow, `dur_snap` exit, Sonner layout.
pub fn toast_motion() -> ToastMotion {
    ToastMotion {
        duration: rv_ui_kit::motion::dur_base(),
        exit_duration: rv_ui_kit::motion::dur_snap(),
        collapsed_visible: 3,
        ..ToastMotion::sonner()
    }
}

/// Toast severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastTone {
    Ok,
    Warn,
    Err,
    Info,
}

/// One toast in stack order.
#[derive(Debug)]
pub struct ToastItem {
    pub id: u64,
    pub message: SharedString,
    pub tone: ToastTone,
    pub action: Option<ToastAction>,
    pub status: ToastTransitionStatus,
}

/// Optional action displayed beside a toast's message.
pub struct ToastAction {
    pub label: SharedString,
    pub disabled: bool,
    pub on_press: Rc<dyn Fn(&mut Window, &mut App)>,
}

impl_debug_non_exhaustive!(ToastAction, label, disabled);

type DismissHandler = Rc<dyn Fn(u64, &mut Window, &mut App)>;
type ExpandedHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;

#[derive(Clone, Copy, Default)]
struct SwipeGesture {
    active: bool,
    start_x: Pixels,
    started_at: Option<Instant>,
    offset_x: Pixels,
}

struct ToastHotkeyElement {
    focus: FocusHandle,
    has_items: bool,
}

impl Element for ToastHotkeyElement {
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
            div().size_0().into_any_element().request_layout(window, cx),
            (),
        )
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: gpui_kit::Bounds<Pixels>,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: gpui_kit::Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) {
        if !self.has_items {
            return;
        }
        let focus = self.focus.clone();
        let parent_view = window.current_view();
        window.on_key_event(move |event: &KeyDownEvent, phase, window, cx| {
            if !phase.bubble() || is_editable_context(window) {
                return;
            }
            let mods = event.keystroke.modifiers;
            if mods.alt
                && !mods.control
                && !mods.platform
                && !mods.shift
                && event.keystroke.key == "t"
            {
                focus.focus(window, cx);
                cx.notify(parent_view);
                cx.stop_propagation();
            }
        });
    }
}

/// Displays toasts in a collapsible Sonner stack (`Role::Region`, `Alt+T` focus/expand, swipe dismiss).
#[derive(IntoElement)]
pub struct ToastStack {
    items: Vec<ToastItem>,
    close_label: SharedString,
    accessibility_label: Option<SharedString>,
    state: Option<ToastStackState>,
    theme: MonoTheme,
    on_dismiss: DismissHandler,
    on_expanded_change: Option<ExpandedHandler>,
}

impl fmt::Debug for ToastStack {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ToastStack")
            .field("count", &self.items.len())
            .finish_non_exhaustive()
    }
}

impl ToastStack {
    pub fn new(
        items: Vec<ToastItem>,
        close_label: SharedString,
        theme: MonoTheme,
        on_dismiss: impl Fn(u64, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            items,
            close_label,
            accessibility_label: None,
            state: None,
            theme,
            on_dismiss: Rc::new(on_dismiss),
            on_expanded_change: None,
        }
    }

    builder_setters! {
        opt_into accessibility_label: SharedString;
        opt state: ToastStackState;
        opt_rc on_expanded_change: (bool, &mut Window, &mut App);
    }
}

impl RenderOnce for ToastStack {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            items,
            close_label,
            accessibility_label,
            state,
            theme,
            on_dismiss,
            on_expanded_change,
        } = self;
        let rtl = LayoutDirection::global(cx).is_rtl();
        let anchor = if rtl {
            gpui_kit::Anchor::BottomLeft
        } else {
            gpui_kit::Anchor::BottomRight
        };
        let stack_state = state.unwrap_or_else(|| {
            window
                .use_keyed_state("rv-toast-stack-state", cx, |_, _| {
                    ToastStackState::default()
                })
                .read(cx)
                .clone()
        });
        let stack_focus = window
            .use_keyed_state("rv-toast-stack-focus", cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let expanded = stack_state.is_expanded();
        let prev_expanded =
            window.use_keyed_state("rv-toast-stack-prev-expanded", cx, |_, _| false);
        let changed = *prev_expanded.read(cx) != expanded;
        if changed {
            prev_expanded.update(cx, |prev, _| *prev = expanded);
        }
        if changed && let Some(cb) = &on_expanded_change {
            cb(expanded, window, cx);
        }

        let has_items = !items.is_empty();
        let count = items.len();
        let parent_view = window.current_view();
        let mut stack = BaseToastStack::new("toast-overlay", stack_state)
            .role(gpui_kit::Role::Region)
            .aria_label(accessibility_label.unwrap_or_else(|| "Notifications".into()))
            .aria_keyshortcuts("Alt+T")
            .focus_handle(stack_focus.clone())
            .motion(toast_motion())
            .placement(anchor)
            .w(TOAST_MAX_W)
            .absolute()
            .bottom_4()
            .inset_e(metrics::SPACE_16, cx);
        stack = stack.child(ToastHotkeyElement {
            focus: stack_focus,
            has_items,
        });

        for (index, toast) in items.into_iter().enumerate() {
            let id = toast.id;
            let rank = count.saturating_sub(1 + index);
            let interactive = expanded || rank == 0;
            let row_id = SharedString::from(format!("toast-{id}"));
            let tone = match toast.tone {
                ToastTone::Ok => theme.ok,
                ToastTone::Warn => theme.warn,
                ToastTone::Err => theme.err,
                ToastTone::Info => theme.fg_2,
            };
            let tone_icon = match toast.tone {
                ToastTone::Ok => IconName::Check,
                ToastTone::Warn => IconName::TriangleAlert,
                ToastTone::Err => IconName::CircleAlert,
                ToastTone::Info => IconName::Info,
            };
            let (role, live) = if matches!(toast.tone, ToastTone::Err) {
                (gpui_kit::Role::Status, accesskit::Live::Assertive)
            } else {
                (gpui_kit::Role::Status, accesskit::Live::Polite)
            };
            // Fades an `Ending` toast out over `dur_snap`; `ReducedMotion::Finish`
            // settles it immediately when the app asks for reduced motion.
            let opacity = rv_ui_kit::motion::sample_bool(
                (row_id.clone(), "ending"),
                toast.status != ToastTransitionStatus::Ending,
                rv_ui_kit::motion::transition_snap(),
                window,
                cx,
            );
            let swipe =
                window.use_keyed_state((ElementId::from(row_id.clone()), "swipe"), cx, |_, _| {
                    Rc::new(Cell::new(SwipeGesture::default()))
                });
            let swipe_cell = swipe.read(cx).clone();
            let swipe_dx = if interactive {
                swipe_cell.get().offset_x
            } else {
                px(0.)
            };
            let exit_slide = if rtl {
                -EXIT_SLIDE_PX * (1.0 - opacity)
            } else {
                EXIT_SLIDE_PX * (1.0 - opacity)
            };
            let swipe_fade = if swipe_dx.abs() > px(0.) {
                (1.0 - (f32::from(swipe_dx.abs()) / 120.0)).clamp(0.4, 1.0)
            } else {
                1.0
            };
            let dismiss = Rc::clone(&on_dismiss);
            let dismiss_swipe = Rc::clone(&on_dismiss);
            let swipe_down = Rc::clone(&swipe_cell);
            let swipe_move = Rc::clone(&swipe_cell);
            let swipe_up = Rc::clone(&swipe_cell);
            let row = div()
                .id(row_id.clone())
                .role(role)
                .when(interactive, |this| this.occlude())
                .relative()
                .left(swipe_dx + exit_slide)
                .flex_row_dir(cx)
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .min_w(TOAST_MIN_W)
                .max_w(TOAST_MAX_W)
                .rounded(metrics::RADIUS_XL)
                .bg(theme.bg_elev)
                .border_1()
                .border_color(theme.border_strong)
                .shadow(rv_ui_kit::elevation::elevation_shadows(
                    ElevationLevel::Popover,
                    &theme,
                ))
                .opacity(opacity * swipe_fade)
                .text_color(theme.fg)
                .text_size(metrics::FONT_SIZE_SM)
                .font_features(tabular_font_features())
                .aria_label(toast.message.clone())
                .map(move |el| toast_live_region(el, live))
                .test_text(toast.message.clone())
                .when(interactive, |this| {
                    this.on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                        let now = cx.background_executor().now();
                        swipe_down.set(SwipeGesture {
                            active: true,
                            start_x: ev.position.x,
                            started_at: Some(now),
                            offset_x: px(0.),
                        });
                    })
                    .child(WindowDragCapture::new(
                        move |ev: &MouseMoveEvent, _, cx| {
                            let cur = swipe_move.get();
                            if !cur.active {
                                return;
                            }
                            if !ev.dragging() || ev.pressed_button != Some(MouseButton::Left) {
                                swipe_move.set(SwipeGesture::default());
                                cx.notify(parent_view);
                                return;
                            }
                            let raw = ev.position.x - cur.start_x;
                            let clamped = if rtl {
                                raw.min(px(0.))
                            } else {
                                raw.max(px(0.))
                            };
                            swipe_move.set(SwipeGesture {
                                offset_x: clamped,
                                ..cur
                            });
                            cx.notify(parent_view);
                            cx.stop_propagation();
                        },
                        move |ev: &MouseUpEvent, window, cx| {
                            if ev.button != MouseButton::Left {
                                return;
                            }
                            let cur = swipe_up.take();
                            if !cur.active {
                                return;
                            }
                            let dist = cur.offset_x.abs();
                            let now = cx.background_executor().now();
                            let elapsed_ms = cur.started_at.map_or(0.0, |t| {
                                now.saturating_duration_since(t).as_secs_f32() * 1000.0
                            });
                            let velocity = if elapsed_ms > 0.0 {
                                f32::from(dist) / elapsed_ms
                            } else {
                                0.0
                            };
                            if dist >= SWIPE_DISMISS_PX
                                || (dist >= SWIPE_MIN_FLICK_PX && velocity >= SWIPE_VELOCITY_PX_MS)
                            {
                                dismiss_swipe(id, window, cx);
                            } else {
                                cx.notify(parent_view);
                            }
                        },
                    ))
                })
                .child(Icon::new(tone_icon).xsmall().text_color(tone))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_start(cx)
                        .child(toast.message),
                )
                .when_some(toast.action, |this, action| {
                    this.child(
                        MonoButton::new(
                            SharedString::from(format!("toast-action-{id}")),
                            action.label,
                        )
                        .size(ControlSize::Compact)
                        .build(&theme, cx)
                        .disabled(action.disabled)
                        .on_click(move |_, window, cx| {
                            if interactive {
                                (action.on_press)(window, cx);
                            }
                        }),
                    )
                })
                .child(
                    MonoButton::icon_only(
                        SharedString::from(format!("toast-dismiss-{id}")),
                        IconName::X,
                        close_label.clone(),
                    )
                    .variant(MonoButtonVariant::Ghost)
                    .size(ControlSize::Compact)
                    .build(&theme, cx)
                    .on_click(move |_, window, cx| {
                        if interactive {
                            dismiss(id, window, cx);
                        }
                    }),
                )
                .test_support();
            stack = stack.item(row_id, row);
        }
        ElementPortal::new(stack).priority(20)
    }
}

fn toast_live_region(element: Stateful<Div>, live: accesskit::Live) -> Stateful<Div> {
    let annotate = move |node: &mut accesskit::Node| node.set_live(live);
    #[cfg(any(test, feature = "test-support"))]
    {
        use gpui_kit::Element;
        // GPUI Kit's headless snapshots read write_a11y_info and omit synthetic properties.
        let mut node =
            accesskit::Node::new(element.a11y_role().expect("toast row has a status role"));
        element.write_a11y_info(&mut node);
        annotate(&mut node);
        accesskit_probe::record(
            Element::id(&element).expect("toast row has a stable ID"),
            node,
        );
    }
    element.a11y_synthetic_children(move |builder| annotate(builder.parent_node()))
}

#[cfg(any(test, feature = "test-support"))]
pub mod accesskit_probe {
    use gpui_kit::{ElementId, accesskit};
    use std::cell::RefCell;

    thread_local! {
        static LAST_TOAST: RefCell<Option<(ElementId, accesskit::Node)>> = const { RefCell::new(None) };
    }

    pub fn record(id: ElementId, node: accesskit::Node) {
        LAST_TOAST.replace(Some((id, node)));
    }

    pub fn take() -> Option<(ElementId, accesskit::Node)> {
        LAST_TOAST.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, InputEvent as _, Render, TestAppContext};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::Cell;

    struct ToastHarness {
        actions: Rc<Cell<u32>>,
        dismissed: Rc<Cell<Option<u64>>>,
        status: Rc<Cell<ToastTransitionStatus>>,
    }

    impl Render for ToastHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let status = self.status.get();
            let items = (1..=4)
                .map(|id| ToastItem {
                    id,
                    message: format!("Message {id}").into(),
                    tone: ToastTone::Info,
                    status,
                    action: (id == 4).then(|| {
                        let actions = Rc::clone(&self.actions);
                        ToastAction {
                            label: "Retry".into(),
                            disabled: true,
                            on_press: Rc::new(move |_, _| actions.set(actions.get() + 1)),
                        }
                    }),
                })
                .collect();
            let dismissed = Rc::clone(&self.dismissed);
            let theme =
                MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
            div().relative().size_full().child(ToastStack::new(
                items,
                "Close".into(),
                theme,
                move |id, _, _| dismissed.set(Some(id)),
            ))
        }
    }

    fn open_harness(
        cx: &mut TestAppContext,
        locale: Locale,
        reduce_motion: bool,
    ) -> (
        Rc<Cell<u32>>,
        Rc<Cell<Option<u64>>>,
        Rc<Cell<ToastTransitionStatus>>,
        gpui_kit::AnyWindowHandle,
    ) {
        let actions = Rc::new(Cell::new(0));
        let dismissed = Rc::new(Cell::new(None));
        let status = Rc::new(Cell::new(ToastTransitionStatus::Present));
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(reduce_motion);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                locale,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, _) = rv_ui_kit::test_support::open_test_window(cx, None, |_, cx| {
            cx.new(|_| ToastHarness {
                actions: Rc::clone(&actions),
                dismissed: Rc::clone(&dismissed),
                status: Rc::clone(&status),
            })
        });
        (actions, dismissed, status, window)
    }

    #[gpui_kit::test]
    fn toast_stack_shows_last_three_and_respects_disabled_action(cx: &mut TestAppContext) {
        let (actions, dismissed, _, window) = open_harness(cx, Locale::EnUs, true);

        cx.update_window(window, |_, window, cx| {
            // Two frames: the stack measures row heights in prepaint and reflows.
            window.render_frame(cx);
            window.render_frame(cx);
            assert!(!window.find("toast-1").visible());
            for id in ["toast-2", "toast-3", "toast-4"] {
                assert!(window.find(id).visible());
            }
            // Collapsed behind-toast dismiss is gated (`rank > 0 && !expanded`).
            window.click("toast-dismiss-3", cx);
            assert_eq!(dismissed.get(), None);

            assert_eq!(window.find("toast-action-4").disabled(), Some(true));
            window.click("toast-action-4", cx);
            assert_eq!(actions.get(), 0);
            window.click("toast-dismiss-4", cx);
            assert_eq!(dismissed.get(), Some(4));

            // Hovering fans out all 4 mounted toasts and enables behind-toast actions.
            window.hover("toast-overlay", cx);
            window.render_frame(cx);
            assert!(window.find("toast-1").visible());
            window.click("toast-dismiss-3", cx);
            assert_eq!(dismissed.get(), Some(3));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn toast_err_tone_uses_alert_role_assertive_live_and_swipe_dismisses(cx: &mut TestAppContext) {
        let dismissed = Rc::new(Cell::new(None));
        let expanded_events = Rc::new(std::cell::RefCell::new(Vec::new()));
        let state = ToastStackState::default();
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
        struct ErrHarness {
            dismissed: Rc<Cell<Option<u64>>>,
            expanded_events: Rc<std::cell::RefCell<Vec<bool>>>,
            state: ToastStackState,
        }
        impl Render for ErrHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let dismissed = Rc::clone(&self.dismissed);
                let expanded_events = Rc::clone(&self.expanded_events);
                let theme =
                    MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
                div().relative().size_full().child(
                    ToastStack::new(
                        vec![ToastItem {
                            id: 99,
                            message: "Disk full".into(),
                            tone: ToastTone::Err,
                            action: None,
                            status: ToastTransitionStatus::Present,
                        }],
                        "Close".into(),
                        theme,
                        move |id, _, _| dismissed.set(Some(id)),
                    )
                    .accessibility_label("App Notifications")
                    .state(self.state.clone())
                    .on_expanded_change(move |exp, _, _| {
                        expanded_events.borrow_mut().push(exp);
                    }),
                )
            }
        }
        let (window, _) = rv_ui_kit::test_support::open_test_window(cx, None, |_, cx| {
            let d = Rc::clone(&dismissed);
            let e = Rc::clone(&expanded_events);
            let s = state.clone();
            cx.new(|_| ErrHarness {
                dismissed: d,
                expanded_events: e,
                state: s,
            })
        });
        let _ = accesskit_probe::take();
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("toast-overlay").role(),
                Some(gpui_kit::Role::Region)
            );
            assert_eq!(window.find("toast-99").role(), Some(gpui_kit::Role::Status));
            let (id, node) = accesskit_probe::take().expect("err toast probe");
            assert_eq!(id, ElementId::Name("toast-99".into()));
            assert_eq!(node.live(), Some(accesskit::Live::Assertive));

            // 50 px rightward horizontal swipe triggers dismiss.
            let bounds = window.find("toast-99").bounds();
            let start = bounds.center();
            window.dispatch_event(
                gpui_kit::MouseDownEvent {
                    position: start,
                    button: MouseButton::Left,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(
                gpui_kit::MouseMoveEvent {
                    position: start + gpui_kit::point(px(50.), px(0.)),
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(
                gpui_kit::MouseUpEvent {
                    position: start + gpui_kit::point(px(50.), px(0.)),
                    button: MouseButton::Left,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            assert_eq!(dismissed.get(), Some(99));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn toast_stack_anchors_sonner_layout_and_fades_ending_toasts(cx: &mut TestAppContext) {
        let (_, _, status, window) = open_harness(cx, Locale::EnUs, false);

        // Measure row heights, then let the enter springs settle.
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.executor()
            .advance_clock(rv_ui_kit::motion::dur_base() * 5);
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let overlay = window.find("toast-overlay").bounds();
            let viewport = window.viewport_size();
            // LTR: bottom-end anchor keeps the stack 16 px off the trailing edge.
            assert!(overlay.right() <= viewport.width - px(16.) + px(1.));
            assert!(overlay.right() >= viewport.width - px(16.) - px(1.));

            // Collapsed Sonner stack: layers are vertically offset by `collapsed_peek`.
            let newest = window.find("toast-4").bounds();
            let older = window.find("toast-3").bounds();
            assert_eq!(newest.origin.y - older.origin.y, px(14.));
        })
        .unwrap();

        // Flip the lifecycle phase; the row stays mounted while it fades out.
        status.set(ToastTransitionStatus::Ending);
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.update_window(window, |_, window, _| {
            assert!(window.find("toast-4").visible());
        })
        .unwrap();
        cx.executor()
            .advance_clock(rv_ui_kit::motion::dur_snap() / 2);
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.update_window(window, |_, window, _| {
            assert!(window.find("toast-4").visible());
        })
        .unwrap();
        cx.executor().advance_clock(rv_ui_kit::motion::dur_snap());
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.update_window(window, |_, window, _| {
            assert!(!window.find("toast-4").visible());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn toast_stack_mirrors_to_the_leading_edge_in_rtl(cx: &mut TestAppContext) {
        let (_, _, _, window) = open_harness(cx, Locale::Ar, true);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let overlay = window.find("toast-overlay").bounds();
            // RTL: bottom-start anchor flips the same physical offset to the left.
            assert!((overlay.left() - px(16.)).abs() <= px(1.));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn toast_swipe_dismiss_continues_and_commits_outside_toast_hitbox(cx: &mut TestAppContext) {
        let (_, dismissed, _, window) = open_harness(cx, Locale::EnUs, true);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let bounds = window.find("toast-4").bounds();
            let start = bounds.center();
            window.dispatch_event(
                gpui_kit::MouseDownEvent {
                    position: start,
                    button: MouseButton::Left,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            // Move pointer diagonally far outside the toast row hitbox before releasing.
            let outside_pos = gpui_kit::point(start.x + px(120.), bounds.top() - px(100.));
            assert!(!bounds.contains(&outside_pos));
            window.dispatch_event(
                gpui_kit::MouseMoveEvent {
                    position: outside_pos,
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(
                gpui_kit::MouseUpEvent {
                    position: outside_pos,
                    button: MouseButton::Left,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            assert_eq!(
                dismissed.get(),
                Some(4),
                "swipe dismiss must commit even when pointer exits toast vertical bounds"
            );
        })
        .unwrap();
    }
}
