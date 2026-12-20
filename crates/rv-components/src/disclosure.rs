//! Collapsible disclosure primitive built on `gpui_kit::base::Collapsible`.
use super::button::{MonoButton, MonoButtonVariant};

use gpui_kit::base::{
    Collapsible as BaseCollapsible, LogicalStyledExt, StyledExt as _, TestSupportExt, TestTextExt,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, FocusHandle, IntoElement, ParentElement, RenderOnce, SharedString,
    StyleRefinement, Styled, Window, div, radians,
};
use rv_ui_kit::cdk::accordion::AccordionState;
use rv_ui_kit::cdk::bidi::Direction;
use rv_ui_kit::icon::{Icon, IconName};
use rv_ui_kit::theme::MonoTheme;
use rv_ui_kit::theme::metrics;
use std::f32::consts::FRAC_PI_2;
use std::rc::Rc;

/// Where the disclosure chevron sits relative to the trigger content.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DisclosureChevron {
    #[default]
    Leading,
    Trailing,
    None,
}

/// Direction-aware chevron icon for a disclosure trigger.
pub fn disclosure_chevron(open: bool, cx: &App) -> IconName {
    if open {
        IconName::ChevronDown
    } else if Direction::global(cx).is_rtl() {
        IconName::ChevronLeft
    } else {
        IconName::ChevronRight
    }
}

type ToggleHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;
type ContentBuilder = Box<dyn FnOnce(&mut Window, &mut App) -> AnyElement>;

/// Controlled collapsible disclosure section backed by `gpui_kit::base::Collapsible`.
///
/// Pairs a focus-ringed [`MonoButton`] (`MonoButtonVariant::Subtle`) trigger with an
/// RTL-aware chevron and `aria_expanded`. When motion is enabled, the body expands and
/// collapses through `Presence` + `Collapsible::reveal` with opacity interpolation, and
/// a lazy [`Self::content_fn`] is only invoked while the reveal should render, so a closed
/// section mounts nothing. Reduced motion bypasses the reveal entirely and mounts the body
/// synchronously.
#[derive(IntoElement)]
pub struct Disclosure {
    id: ElementId,
    trigger_id: ElementId,
    open: bool,
    disabled: bool,
    chevron: DisclosureChevron,
    aria_label: Option<SharedString>,
    aria_description: Option<SharedString>,
    trigger_label: Option<SharedString>,
    trigger_content: Option<AnyElement>,
    content: Option<AnyElement>,
    content_fn: Option<ContentBuilder>,
    focus_handle: Option<FocusHandle>,
    theme: MonoTheme,
    style: StyleRefinement,
    trigger_style: StyleRefinement,
    on_toggle: Option<ToggleHandler>,
}

impl_debug_non_exhaustive!(Disclosure, id);

impl Disclosure {
    pub fn new(
        id: impl Into<ElementId>,
        trigger_id: impl Into<ElementId>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            trigger_id: trigger_id.into(),
            open: false,
            disabled: false,
            chevron: DisclosureChevron::Leading,
            aria_label: None,
            aria_description: None,
            trigger_label: None,
            trigger_content: None,
            content: None,
            content_fn: None,
            focus_handle: None,
            theme,
            style: StyleRefinement::default(),
            trigger_style: StyleRefinement::default(),
            on_toggle: None,
        }
    }

    builder_setters! {
        open: bool;
        disabled: bool;
        chevron: DisclosureChevron;
        opt_into aria_label: SharedString;
        opt_into aria_description: SharedString;
        /// Custom trigger body placed beside the directional chevron.
        opt_el trigger_content;
        /// Collapsible body rendered when `open` is `true`.
        opt_el content;
        /// Binds a caller-owned focus handle to the disclosure trigger button.
        opt_ref_clone track_focus -> focus_handle: FocusHandle;
        /// Invoked with the requested next `open` state (`!self.open`).
        opt_rc on_toggle: (bool, &mut Window, &mut App);
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        let label = label.into();
        if self.aria_label.is_none() {
            self.aria_label = Some(label.clone());
        }
        self.trigger_label = Some(label);
        self
    }

    /// Refines styles on the trigger button itself.
    pub fn trigger_style(mut self, style: StyleRefinement) -> Self {
        self.trigger_style.refine(&style);
        self
    }

    /// Lazily built body: invoked only while the reveal should render (open, entering or
    /// exiting), so a closed disclosure never builds its subtree.
    pub fn content_fn(
        mut self,
        f: impl FnOnce(&mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        self.content_fn = Some(Box::new(f));
        self
    }
}

impl_styled!(Disclosure);

impl RenderOnce for Disclosure {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id;
        let trigger_id = self.trigger_id;
        let open = self.open;
        let disabled = self.disabled;
        let chevron = self.chevron;
        let theme = self.theme;
        let aria_label = self.aria_label;
        let aria_description = self.aria_description;
        let trigger_label = self.trigger_label;
        let trigger_content = self.trigger_content;
        let content = self.content.take();
        let content_fn = self.content_fn.take();
        let focus_handle = self.focus_handle;
        let on_toggle = self.on_toggle;
        let trigger_style = self.trigger_style;
        let style = self.style;

        let rtl = Direction::global(cx).is_rtl();
        let acc_state = window.use_keyed_state((id.clone(), "cdk-accordion"), cx, |_, _| {
            AccordionState::new(format!("{id:?}"), true)
        });
        acc_state.update(cx, |s, _| {
            s.register_item("item", disabled);
            s.set_expanded("item", open);
        });
        let chevron_icon = if rtl {
            IconName::ChevronLeft
        } else {
            IconName::ChevronRight
        };
        let rotation = rv_ui_kit::motion::sample_bool(
            (id.clone(), "chevron"),
            open,
            rv_ui_kit::motion::transition_snap(),
            window,
            cx,
        );
        let chevron_angle = rotation * if rtl { -FRAC_PI_2 } else { FRAC_PI_2 };
        let chevron_color = theme.fg_3;
        let hover_color = theme.fg;
        let make_chevron = || {
            div()
                .id((id.clone(), "chevron"))
                .test_support()
                .flex_shrink_0()
                .text_color(chevron_color)
                .when(!disabled, |this| {
                    this.group_hover("mono-disclosure", move |style| {
                        style.text_color(hover_color)
                    })
                })
                .child(
                    Icon::new(chevron_icon)
                        .size(metrics::ICON_SIZE_SM)
                        .rotate(radians(chevron_angle)),
                )
        };

        let trigger = MonoButton::bare(trigger_id)
            .variant(MonoButtonVariant::Subtle)
            .build_base(&theme)
            .when_some(focus_handle, |this, handle| this.track_focus(&handle))
            .disabled(disabled)
            .group("mono-disclosure")
            .min_h(metrics::CONTROL_H_MD)
            .px(metrics::SPACE_6)
            .aria_expanded(open)
            .flex_row_dir(cx)
            .items_center()
            .gap_1()
            .rounded(metrics::RADIUS_SM)
            .when_some(aria_label, |this, label| this.accessibility_label(label))
            .when_some(aria_description, |this, desc| this.aria_description(desc))
            .when(chevron == DisclosureChevron::Leading, |this| {
                this.child(make_chevron())
            })
            .when_some(trigger_content, |this, content| this.child(content))
            .when_some(trigger_label, |this, label| {
                this.child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(metrics::FONT_SIZE_SM)
                        .text_start(cx)
                        .child(label.clone().test_text(label)),
                )
            })
            .when(chevron == DisclosureChevron::Trailing, |this| {
                this.child(make_chevron())
            })
            .refine_style(&trigger_style)
            .when_some(on_toggle, |this, on_toggle| {
                this.on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    let next = acc_state.update(cx, |s, _| s.toggle("item"));
                    on_toggle(next, window, cx);
                })
            });

        let mut collapsible = BaseCollapsible::new()
            .open(open)
            .w_full()
            .flex()
            .flex_col()
            .child(trigger);

        let build_body = |window: &mut Window, cx: &mut App| {
            content
                .or_else(|| content_fn.map(|build| build(window, cx)))
                .unwrap_or_else(|| div().into_any_element())
        };
        if !cx.reduce_motion() {
            let sample = rv_ui_kit::motion::sample_presence(
                (id.clone(), "reveal"),
                open,
                rv_ui_kit::motion::transition_base(),
                rv_ui_kit::motion::transition_snap(),
                window,
                cx,
            );
            if sample.should_render() {
                let body = div()
                    .w_full()
                    .opacity(sample.progress)
                    .child(build_body(window, cx));
                collapsible = collapsible
                    .content(body)
                    .reveal((id.clone(), "motion-reveal"), sample.progress);
            }
        } else if open {
            collapsible = collapsible.content(build_body(window, cx));
        }

        div()
            .id(id)
            .test_support()
            .w_full()
            .flex()
            .flex_col()
            .refine_style(&style)
            .child(collapsible)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, div, px, size};
    use rv_core::{ColorThemeId, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;

    struct DisclosureHarness {
        open: bool,
        theme: MonoTheme,
        focus: FocusHandle,
    }

    impl Render for DisclosureHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let open = self.open;
            let view = cx.entity();
            div().size_full().p_4().child(
                Disclosure::new("disc-card", "disc-toggle", self.theme)
                    .open(open)
                    .label("Reasoning trace")
                    .track_focus(&self.focus)
                    .on_toggle(move |next, _, cx| {
                        view.update(cx, |this, cx| {
                            this.open = next;
                            cx.notify();
                        });
                    })
                    .content(
                        div()
                            .id("disc-body")
                            .test_support()
                            .child("Expanded trace details".test_text("Expanded trace details")),
                    ),
            )
        }
    }

    #[gpui_kit::test]
    fn disclosure_toggles_content_and_aria_expanded(cx: &mut TestAppContext) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
        });
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(400.), px(300.))),
            |_, cx| {
                let focus = cx.focus_handle();
                cx.new(|_| DisclosureHarness {
                    open: false,
                    theme,
                    focus,
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("disc-toggle").expanded(), Some(false));
            assert_eq!(window.find("disc-toggle").label(), Some("Reasoning trace"));
            assert_eq!(window.find("disc-card").label(), None);
            assert!(window.try_find("disc-body").is_none());

            let focus = entity.read(cx).focus.clone();
            focus.focus(window, cx);
            window.render_frame(cx);
            assert_eq!(window.find("disc-toggle").focused(), Some(true));

            window.click("disc-toggle", cx);
            window.render_frame(cx);
            assert_eq!(window.find("disc-toggle").expanded(), Some(true));
            assert!(window.find("disc-body").visible());

            window.click("disc-toggle", cx);
            window.render_frame(cx);
            assert_eq!(window.find("disc-toggle").expanded(), Some(false));
            assert!(window.try_find("disc-body").is_none());
        })
        .unwrap();
    }

    struct LazyHarness {
        open: bool,
        calls: Rc<std::cell::Cell<usize>>,
        theme: MonoTheme,
    }

    impl Render for LazyHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = cx.entity();
            let calls = Rc::clone(&self.calls);
            div().size_full().p_4().child(
                Disclosure::new("lazy-disc", "lazy-disc-toggle", self.theme)
                    .open(self.open)
                    .label("Trace")
                    .on_toggle(move |next, _, cx| {
                        view.update(cx, |this, cx| {
                            this.open = next;
                            cx.notify();
                        });
                    })
                    .content_fn(move |_, _| {
                        calls.set(calls.get() + 1);
                        div()
                            .id("lazy-body")
                            .test_support()
                            .h(px(40.))
                            .child("Body")
                            .into_any_element()
                    }),
            )
        }
    }

    #[gpui_kit::test]
    fn disclosure_lazy_content_fn_animates_expand_collapse_rapid_reversal_and_unmounts_when_absent(
        cx: &mut TestAppContext,
    ) {
        use std::time::Duration;

        let calls = Rc::new(std::cell::Cell::new(0));
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let window_calls = Rc::clone(&calls);
        cx.update(gpui_kit::init);
        let (window, entity) = rv_ui_kit::test_support::open_test_window(cx, None, move |_, cx| {
            let calls = Rc::clone(&window_calls);
            cx.new(move |_| LazyHarness {
                open: false,
                calls,
                theme,
            })
        });
        let set_open = |cx: &mut TestAppContext, open: bool| {
            cx.update(|cx| {
                entity.update(cx, |harness, cx| {
                    harness.open = open;
                    cx.notify();
                });
            });
        };
        let reveal_height = |cx: &mut TestAppContext| -> Option<f32> {
            let mut height = None;
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                if window.try_find("lazy-body").is_some() {
                    let card_h: f32 = window.find("lazy-disc").bounds().size.height.into();
                    let trigger_h: f32 =
                        window.find("lazy-disc-toggle").bounds().size.height.into();
                    height = Some((card_h - trigger_h).max(0.0));
                }
            })
            .unwrap();
            height
        };

        assert_eq!(reveal_height(cx), None);
        assert_eq!(calls.get(), 0, "a closed disclosure builds nothing");

        set_open(cx, true);
        reveal_height(cx);
        assert!(calls.get() > 0, "the lazy body builds while entering");

        cx.executor().advance_clock(Duration::from_millis(100));
        let middle = reveal_height(cx).expect("mid-flight reveal");
        assert!(
            0.0 < middle && middle < 40.0,
            "the reveal expands smoothly, got {middle}"
        );
        cx.executor().advance_clock(Duration::from_millis(200));
        let expanded = reveal_height(cx).expect("settled reveal");
        assert!((expanded - 40.0).abs() < 0.5, "fully open, got {expanded}");

        set_open(cx, false);
        assert!(
            reveal_height(cx).is_some(),
            "closing keeps the body mounted while it animates out"
        );
        cx.executor().advance_clock(Duration::from_millis(300));
        assert_eq!(reveal_height(cx), None, "the reveal unmounts when absent");
        let settled_calls = calls.get();
        assert_eq!(reveal_height(cx), None);
        assert_eq!(
            calls.get(),
            settled_calls,
            "an absent disclosure does not rebuild its body"
        );

        // Rapid double toggle reverses mid-flight without sticking or panicking.
        set_open(cx, true);
        reveal_height(cx);
        cx.executor().advance_clock(Duration::from_millis(40));
        set_open(cx, false);
        reveal_height(cx);
        cx.executor().advance_clock(Duration::from_millis(30));
        set_open(cx, true);
        reveal_height(cx);
        cx.executor().advance_clock(Duration::from_millis(100));
        assert!(reveal_height(cx).is_some(), "the reversal keeps the body");
        cx.executor().advance_clock(Duration::from_millis(400));
        let reopened = reveal_height(cx).expect("reopened reveal");
        assert!((reopened - 40.0).abs() < 0.5, "reopened, got {reopened}");

        // RTL mirrors the chevron and still expands.
        cx.update(|cx| {
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                rv_core::Locale::Ar,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        set_open(cx, false);
        reveal_height(cx);
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window
                    .find((ElementId::from("lazy-disc"), "chevron"))
                    .visible(),
                "the RTL chevron renders"
            );
        })
        .unwrap();
        set_open(cx, true);
        reveal_height(cx);
        cx.executor().advance_clock(Duration::from_millis(400));
        let rtl_open = reveal_height(cx).expect("RTL reveal");
        assert!((rtl_open - 40.0).abs() < 0.5, "RTL expands, got {rtl_open}");
    }
}
