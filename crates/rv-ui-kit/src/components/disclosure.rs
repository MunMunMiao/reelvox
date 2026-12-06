//! Collapsible disclosure primitive built on `gpui_kit::component::collapsible::Collapsible`.
use super::button::{MonoButton, MonoButtonVariant};

use crate::theme::MonoTheme;
use crate::theme::metrics;
use gpui_kit::assets::IconName;
use gpui_kit::base::{
    LayoutDirection, LogicalStyledExt, StyledExt as _, TestSupportExt, TestTextExt,
};
use gpui_kit::component::{Icon, collapsible::Collapsible};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ElementId, IntoElement, ParentElement, RenderOnce, SharedString,
    StyleRefinement, Styled, Window, div, px,
};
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
    } else if LayoutDirection::global(cx).is_rtl() {
        IconName::ChevronLeft
    } else {
        IconName::ChevronRight
    }
}

type ToggleHandler = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// Controlled collapsible disclosure section.
///
/// Wraps [`gpui_kit::component::collapsible::Collapsible`] (backed by
/// [`gpui_kit::base::Collapsible`]) and a focus-ringed [`MonoButton`] (`MonoButtonVariant::Subtle`)
/// trigger with RTL-aware chevron and `aria_expanded`.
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
    motion_id: Option<ElementId>,
    theme: MonoTheme,
    style: StyleRefinement,
    trigger_style: StyleRefinement,
    on_toggle: Option<ToggleHandler>,
}

impl std::fmt::Debug for Disclosure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Disclosure")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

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
            motion_id: None,
            theme,
            style: StyleRefinement::default(),
            trigger_style: StyleRefinement::default(),
            on_toggle: None,
        }
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn chevron(mut self, chevron: DisclosureChevron) -> Self {
        self.chevron = chevron;
        self
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        let label = label.into();
        if self.aria_label.is_none() {
            self.aria_label = Some(label.clone());
        }
        self.trigger_label = Some(label);
        self
    }

    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    pub fn aria_description(mut self, description: impl Into<SharedString>) -> Self {
        self.aria_description = Some(description.into());
        self
    }

    /// Custom trigger body placed beside the directional chevron.
    pub fn trigger_content(mut self, content: impl IntoElement) -> Self {
        self.trigger_content = Some(content.into_any_element());
        self
    }

    /// Refines styles on the trigger button itself.
    pub fn trigger_style(mut self, style: StyleRefinement) -> Self {
        self.trigger_style.refine(&style);
        self
    }

    /// Collapsible body rendered when `open` is `true` (or revealed via `motion_id`).
    pub fn content(mut self, content: impl IntoElement) -> Self {
        self.content = Some(content.into_any_element());
        self
    }

    /// Enables spring reveal animation via [`Collapsible::motion_id`].
    ///
    /// Note: when set, `gpui_base::Collapsible` keeps the collapsed content
    /// mounted in the element tree under a zero-height reveal container.
    pub fn motion_id(mut self, id: impl Into<ElementId>) -> Self {
        self.motion_id = Some(id.into());
        self
    }

    /// Invoked with the requested next `open` state (`!self.open`).
    pub fn on_toggle(mut self, on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_toggle = Some(Rc::new(on_toggle));
        self
    }
}

impl Styled for Disclosure {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Disclosure {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let open = self.open;
        let chevron_icon = disclosure_chevron(open, cx);
        let chevron_color = self.theme.fg_3;
        let hover_color = self.theme.fg;
        let make_chevron = || {
            div()
                .flex_shrink_0()
                .text_color(chevron_color)
                .when(!self.disabled, |this| {
                    this.group_hover("mono-disclosure", move |style| {
                        style.text_color(hover_color)
                    })
                })
                .child(Icon::new(chevron_icon).size(metrics::ICON_SIZE_SM))
        };

        let trigger = MonoButton::bare(self.trigger_id)
            .variant(MonoButtonVariant::Subtle)
            .build_base(&self.theme)
            .disabled(self.disabled)
            .group("mono-disclosure")
            .min_h(metrics::CONTROL_H_MD)
            .px(metrics::SPACE_6)
            .aria_expanded(open)
            .flex_row_dir(cx)
            .items_center()
            .gap_1()
            .rounded(px(self.theme.radius_sm))
            .when_some(self.aria_label.clone(), |this, label| {
                this.accessibility_label(label)
            })
            .when_some(self.aria_description, |this, desc| {
                this.aria_description(desc)
            })
            .when(self.chevron == DisclosureChevron::Leading, |this| {
                this.child(make_chevron())
            })
            .when_some(self.trigger_content, |this, content| this.child(content))
            .when_some(self.trigger_label, |this, label| {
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
            .when(self.chevron == DisclosureChevron::Trailing, |this| {
                this.child(make_chevron())
            })
            .refine_style(&self.trigger_style)
            .when_some(self.on_toggle, |this, on_toggle| {
                this.on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    on_toggle(!open, window, cx);
                })
            });

        let collapsible = Collapsible::new()
            .open(open)
            .when_some(self.motion_id, |this, id| this.motion_id(id))
            .child(trigger)
            .when_some(self.content, |this, content| this.content(content));

        div()
            .id(self.id)
            .test_support()
            .w_full()
            .when_some(self.aria_label, |this, label| this.aria_label(label))
            .refine_style(&self.style)
            .child(collapsible)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, div, px, size};
    use rv_core::ThemePreference;

    struct DisclosureHarness {
        open: bool,
        theme: MonoTheme,
    }

    impl Render for DisclosureHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let open = self.open;
            let view = cx.entity();
            div().size_full().p_4().child(
                Disclosure::new("disc-card", "disc-toggle", self.theme)
                    .open(open)
                    .label("Reasoning trace")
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
        let theme = MonoTheme::resolve(ThemePreference::Dark, true);
        let (window, _) = cx.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(
                gpui_kit::WindowOptions {
                    window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds::new(
                        gpui_kit::Point::default(),
                        size(px(400.), px(300.)),
                    ))),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| DisclosureHarness { open: false, theme }),
            )
            .unwrap()
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("disc-toggle").expanded(), Some(false));
            assert!(window.try_find("disc-body").is_none());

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
}
