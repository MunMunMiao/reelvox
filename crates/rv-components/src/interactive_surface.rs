//! Purpose-built interactive container primitives outside fixed-height form buttons:
//!
//! - [`InteractiveSurface`]: clickable list row, starter card, expandable tool row, or custom
//!   interactive region backed by [`gpui_kit::base::Button`] with mandatory focus-visible ring,
//!   `.test_support()` registration before `.track_focus(...)`, and `AXPress` wiring.
//! - [`StatusBarTrigger`]: `24px` borderless status-footer indicator trigger with [`StatusDot`],
//!   optional ellipsis truncation, tooltip, focus ring, and `AXPress`.

use std::rc::Rc;

use gpui_kit::base::Button as BaseButton;
use gpui_kit::base::{
    Disableable, LogicalStyledExt as _, RoleOverride, TestSupportExt as _, TestTextExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, FocusHandle, Hsla, InteractiveElement, Interactivity,
    IntoElement, ParentElement, RenderOnce, Role, SharedString, StatefulInteractiveElement, Styled,
    Window, accesskit, div, px,
};

use super::badges::StatusDot;
use super::tooltip::build_shell_tooltip;
use rv_ui_kit::elevation::FOCUS_VISIBLE_RING_PX;
use rv_ui_kit::theme::{MonoTheme, metrics, tabular_font_features};

type PressHandler = Rc<dyn Fn(&mut Window, &mut App)>;
type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Clickable container backed by `gpui_kit::base::Button` with automatic focus ring and `AXPress`.
///
/// Use this for clickable list rows, starter cards, expandable MCP tool rows, or canvas hit targets
/// where custom child layout is required. For labelled/icon actions, always use [`super::MonoButton`].
#[must_use = "render InteractiveSurface as a child element"]
#[derive(IntoElement)]
pub struct InteractiveSurface {
    inner: BaseButton,
    theme: MonoTheme,
    focus_ring_enabled: bool,
    tooltip_text: Option<SharedString>,
    disabled: bool,
    click_handlers: Vec<ClickHandler>,
}

impl_debug_non_exhaustive!(InteractiveSurface, disabled);

impl InteractiveSurface {
    /// Creates a focusable, `AXPress`-capable clickable container.
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        let transparent = gpui_kit::transparent_black();
        Self {
            inner: BaseButton::new(id)
                .role(Role::Button)
                .cursor_pointer()
                .styles(|styles| styles.disabled(|style| style.cursor_default()))
                .border(FOCUS_VISIBLE_RING_PX)
                .border_color(transparent),
            theme,
            focus_ring_enabled: true,
            tooltip_text: None,
            disabled: false,
            click_handlers: Vec::new(),
        }
    }

    /// Enables or disables the keyboard `focus-visible` ring (default `true`).
    pub fn focus_ring(mut self, enabled: bool) -> Self {
        self.focus_ring_enabled = enabled;
        self
    }

    /// Overrides the accessibility role (defaults to [`Role::Button`]).
    pub fn role(mut self, role: impl Into<RoleOverride>) -> Self {
        self.inner = self.inner.role(role);
        self
    }

    /// Controls whether this surface participates in keyboard `Tab` navigation.
    pub fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.inner = self.inner.tab_stop(tab_stop);
        self
    }

    /// Attaches a caller-managed focus handle (registered after `.test_support()`).
    pub fn track_focus(mut self, handle: &FocusHandle) -> Self {
        self.inner = self.inner.track_focus(handle);
        self
    }

    /// Sets the accessibility label announced to screen readers and CUA probes.
    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.inner = self.inner.accessibility_label(label);
        self
    }

    /// Sets `aria-expanded` on expandable disclosure/row triggers.
    pub fn aria_expanded(mut self, expanded: bool) -> Self {
        self.inner = self.inner.aria_expanded(expanded);
        self
    }

    /// Sets `aria-selected` on selectable option rows.
    pub fn aria_selected(mut self, selected: bool) -> Self {
        self.inner = self.inner.aria_selected(selected);
        self
    }

    /// Marks the underlying base button as visually/a11y selected.
    pub fn selected(mut self, selected: bool) -> Self {
        self.inner = self.inner.selected(selected);
        self
    }

    /// Attaches a shell tooltip displayed on pointer hover.
    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        let tip = text.into();
        self.tooltip_text = (!tip.is_empty()).then_some(tip);
        self
    }

    /// Registers a click handler invoked on pointer click and synthesized `AXPress`.
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.click_handlers.push(Rc::new(handler));
        self
    }

    /// Registers a simplified activation handler invoked on pointer click and `AXPress`.
    pub fn on_press(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.click_handlers
            .push(Rc::new(move |_, window, cx| handler(window, cx)));
        self
    }

    /// Marks this surface disabled and non-interactive.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self.inner = self.inner.disabled(disabled);
        self
    }

    /// Forwards a custom accessibility action handler to the underlying base button.
    pub fn on_a11y_action(
        mut self,
        action: accesskit::Action,
        listener: impl FnMut(Option<&accesskit::ActionData>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.inner = self.inner.on_a11y_action(action, listener);
        self
    }
}

impl Disableable for InteractiveSurface {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self.inner = self.inner.disabled(disabled);
        self
    }
}

impl Styled for InteractiveSurface {
    fn style(&mut self) -> &mut gpui_kit::StyleRefinement {
        self.inner.style()
    }
}

impl ParentElement for InteractiveSurface {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.inner.extend(elements);
    }
}

impl InteractiveElement for InteractiveSurface {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.inner.interactivity()
    }
}

impl StatefulInteractiveElement for InteractiveSurface {}

impl RenderOnce for InteractiveSurface {
    fn render(mut self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        if self.focus_ring_enabled {
            let focus_color = self.theme.focus;
            self.inner = self
                .inner
                .focus_visible(move |style| style.border_color(focus_color));
        }
        if let Some(tip) = self.tooltip_text
            && !self.disabled
        {
            self.inner = self
                .inner
                .tooltip(move |_, cx| build_shell_tooltip(tip.clone(), cx));
        }
        if !self.disabled && !self.click_handlers.is_empty() {
            let handlers = Rc::new(self.click_handlers);
            let click_handlers = Rc::clone(&handlers);
            let a11y_handlers = handlers;
            self.inner = self
                .inner
                .on_click(move |ev, window, cx| {
                    for h in click_handlers.iter() {
                        h(ev, window, cx);
                    }
                })
                .on_a11y_action(accesskit::Action::Click, move |_, window, cx| {
                    let ev = ClickEvent::default();
                    for h in a11y_handlers.iter() {
                        h(&ev, window, cx);
                    }
                });
        }
        self.inner
    }
}

/// Borderless `24px` status-bar trigger with leading [`StatusDot`] and tabular label.
#[must_use = "render StatusBarTrigger inside the bottom status footer"]
#[derive(IntoElement)]
pub struct StatusBarTrigger {
    id: ElementId,
    text_id: ElementId,
    dot_id: ElementId,
    dot_color: Hsla,
    label: SharedString,
    a11y_label: Option<SharedString>,
    tooltip_text: Option<SharedString>,
    text_color: Hsla,
    theme: MonoTheme,
    truncate: bool,
    on_press: Option<PressHandler>,
}

impl_debug_non_exhaustive!(StatusBarTrigger, id);

impl StatusBarTrigger {
    /// Creates a borderless `24px` status-bar indicator trigger.
    pub fn new(
        id: impl Into<ElementId>,
        dot_id: impl Into<ElementId>,
        dot_color: Hsla,
        text_id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        theme: MonoTheme,
    ) -> Self {
        Self {
            id: id.into(),
            text_id: text_id.into(),
            dot_id: dot_id.into(),
            dot_color,
            label: label.into(),
            a11y_label: None,
            tooltip_text: None,
            text_color: theme.fg_2,
            theme,
            truncate: false,
            on_press: None,
        }
    }

    /// Overrides the accessible label (defaults to the visible `label`).
    pub fn a11y_label(mut self, label: impl Into<SharedString>) -> Self {
        let label = label.into();
        self.a11y_label = (!label.is_empty()).then_some(label);
        self
    }

    /// Overrides the label text color (defaults to `theme.fg_2`).
    pub fn text_color(mut self, color: Hsla) -> Self {
        self.text_color = color;
        self
    }

    /// Enables ellipsis truncation for narrow horizontal status slots (default `false`).
    pub fn truncate(mut self, truncate: bool) -> Self {
        self.truncate = truncate;
        self
    }

    /// Shows a hover tooltip (falls back to `a11y_label` if empty).
    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        let tip = text.into();
        self.tooltip_text = (!tip.is_empty()).then_some(tip);
        self
    }

    /// Activation callback wired to pointer click, `Enter`/`Space`, and `AXPress`.
    pub fn on_press(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_press = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for StatusBarTrigger {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let accessible = self.a11y_label.unwrap_or_else(|| self.label.clone());
        let text_el = div()
            .id(self.text_id)
            .font_features(tabular_font_features())
            .text_size(metrics::FONT_SIZE_XS)
            .text_color(self.text_color)
            .when(self.truncate, |d| {
                d.min_w(px(0.))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
            })
            .test_text(self.label.clone())
            .child(self.label)
            .test_support();

        let mut surface = InteractiveSurface::new(self.id, self.theme)
            .accessibility_label(accessible)
            .h(metrics::CONTROL_H_SM)
            .px(metrics::SPACE_6)
            .rounded(metrics::RADIUS_SM)
            .when(self.truncate, |s| s.min_w(px(0.)).overflow_hidden())
            .when(!self.truncate, |s| s.flex_shrink_0())
            .child(
                div()
                    .flex_row_dir(cx)
                    .items_center()
                    .gap(metrics::SPACE_6)
                    .when(self.truncate, |d| d.min_w(px(0.)).overflow_hidden())
                    .child(StatusDot::new(self.dot_id, self.dot_color))
                    .child(text_el),
            );
        if let Some(tip) = self.tooltip_text {
            surface = surface.tooltip(tip);
        }
        if let Some(handler) = self.on_press {
            surface = surface.on_press(move |window, cx| handler(window, cx));
        }
        surface
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Context, Render, TestAppContext, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::Cell;

    struct SurfaceHarness {
        clicks: Rc<Cell<usize>>,
        theme: MonoTheme,
        disabled: bool,
    }

    impl Render for SurfaceHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let clicks_surface = Rc::clone(&self.clicks);
            let clicks_status = Rc::clone(&self.clicks);
            div()
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    InteractiveSurface::new("surface-item", self.theme)
                        .accessibility_label("Open item")
                        .disabled(self.disabled)
                        .on_press(move |_, _| {
                            clicks_surface.set(clicks_surface.get() + 1);
                        })
                        .child("Interactive row"),
                )
                .child(
                    StatusBarTrigger::new(
                        "status-trigger",
                        "status-dot",
                        self.theme.ok,
                        "status-text",
                        "Bit-Perfect",
                        self.theme,
                    )
                    .on_press(move |_, _| {
                        clicks_status.set(clicks_status.get() + 1);
                    }),
                )
        }
    }

    #[gpui_kit::test]
    fn interactive_surface_and_status_trigger_dispatch_axpress_and_respect_disabled(
        cx: &mut TestAppContext,
    ) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Light, true);
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Light,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let clicks = Rc::new(Cell::new(0));
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(360.), px(160.))),
            |_, cx| {
                cx.new(|_| SurfaceHarness {
                    clicks: Rc::clone(&clicks),
                    theme,
                    disabled: false,
                })
            },
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("surface-item", cx);
            window.render_frame(cx);
            assert_eq!(clicks.get(), 1);
            window.click("status-trigger", cx);
            window.render_frame(cx);
            assert_eq!(clicks.get(), 2);

            entity.update(cx, |this, cx| {
                this.disabled = true;
                cx.notify();
            });
            window.render_frame(cx);
            let disabled_snap = window.find("surface-item");
            assert_eq!(disabled_snap.disabled(), Some(true));
        })
        .expect("verify InteractiveSurface and StatusBarTrigger");
    }
}
