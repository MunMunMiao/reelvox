//! Controlled toggle chips keep their geometry and disabled semantics in both states.

use std::rc::Rc;

use super::control_size::ControlSize;
use super::{MonoButton, MonoButtonVariant};
use crate::tooltip::build_shell_tooltip;
use gpui_kit::assets::IconName;
use gpui_kit::base::{Button, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClickEvent, ElementId, FocusHandle, IntoElement, MouseButton, MouseDownEvent, RenderOnce,
    SharedString, StyleRefinement, Styled, Window,
};
use rv_ui_kit::interaction::{MonoPressState, PressActivation};
use rv_ui_kit::theme::{MonoTheme, ShellTheme};

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type PressHandler = Rc<dyn Fn(&mut Window, &mut App)>;
type MouseDownHandler = Rc<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct MonoToggleChip {
    id: ElementId,
    button: MonoButton,
    active: bool,
    outlined: bool,
    disabled: bool,
    aria_expanded: Option<bool>,
    theme: Option<MonoTheme>,
    tooltip_text: Option<SharedString>,
    focus_handle: Option<FocusHandle>,
    on_press_cb: Option<PressHandler>,
    on_click_handlers: Vec<ClickHandler>,
    on_mouse_down_handlers: Vec<(MouseButton, MouseDownHandler)>,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(MonoToggleChip, id, active, disabled);

impl MonoToggleChip {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        let id = id.into();
        Self {
            id: id.clone(),
            button: MonoButton::new(id, label),
            active: false,
            outlined: true,
            disabled: false,
            aria_expanded: None,
            theme: None,
            tooltip_text: None,
            focus_handle: None,
            on_press_cb: None,
            on_click_handlers: Vec::new(),
            on_mouse_down_handlers: Vec::new(),
            style: StyleRefinement::default(),
        }
    }

    pub(super) fn from_button(button: MonoButton, active: bool) -> Self {
        let tooltip_text = button.default_tooltip();
        let button = button.tooltip(false);
        Self {
            id: button.element_id(),
            button,
            active,
            outlined: false,
            disabled: false,
            aria_expanded: None,
            theme: None,
            tooltip_text,
            focus_handle: None,
            on_press_cb: None,
            on_click_handlers: Vec::new(),
            on_mouse_down_handlers: Vec::new(),
            style: StyleRefinement::default(),
        }
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.active = selected;
        self
    }

    builder_setters! {
        disabled: bool;
        opt aria_expanded: bool;
        opt theme: MonoTheme;
        opt_into_as tooltip -> tooltip_text: SharedString;
        opt_ref_clone track_focus -> focus_handle: FocusHandle;
    }

    delegate_inner!(button;
        size(size: ControlSize);
        icon(icon: IconName);
        into a11y_label(label: SharedString);
    );

    pub fn on_press(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_press_cb = Some(Rc::new(handler));
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click_handlers.push(Rc::new(handler));
        self
    }

    pub fn on_mouse_down(
        mut self,
        button: MouseButton,
        handler: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_mouse_down_handlers.push((button, Rc::new(handler)));
        self
    }

    pub(crate) fn build_base(self, theme: &MonoTheme) -> Button {
        let active = self.active;
        let transparent = gpui_kit::transparent_black();
        let (bg, fg, border, hover) = if active {
            (
                theme.accent_soft,
                theme.accent,
                theme.accent.opacity(0.32),
                theme
                    .accent
                    .opacity(if theme.is_dark { 0.22 } else { 0.15 }),
            )
        } else if self.outlined {
            (
                theme.bg_elev,
                theme.fg_2,
                theme.border,
                theme.surface_menu_hover,
            )
        } else {
            (
                transparent,
                theme.fg_2,
                transparent,
                theme.surface_menu_hover,
            )
        };
        let focus = theme.focus;
        let disabled_fg = theme.fg_3;
        let mut btn = self
            .button
            .variant(MonoButtonVariant::Ghost)
            .tooltip(false)
            .build_base(theme)
            .aria_toggled(gpui_kit::Toggled::from(active))
            .when_some(self.aria_expanded, |btn, expanded| {
                btn.aria_expanded(expanded)
            })
            .disabled(self.disabled)
            .rounded_full()
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_color(fg)
            .hover(move |style| style.bg(hover).text_color(fg))
            .active(move |style| style.bg(hover))
            .focus_visible(move |style| style.border_color(focus))
            .styles(move |styles| {
                styles.disabled(move |style| {
                    style
                        .bg(bg)
                        .border_color(border)
                        .text_color(disabled_fg)
                        .opacity(0.5)
                        .cursor_default()
                })
            });
        if let Some(handle) = self.focus_handle {
            btn = btn.track_focus(&handle);
        }
        if let Some(tip) = self.tooltip_text
            && !self.disabled
        {
            btn = btn.tooltip(move |_, cx| build_shell_tooltip(tip.clone(), cx));
        }
        if let Some(on_press) = self.on_press_cb {
            btn = btn.on_click(move |_, window, cx| on_press(window, cx));
        }
        for handler in self.on_click_handlers {
            btn = btn.on_click(move |ev, window, cx| handler(ev, window, cx));
        }
        btn.refine_style(&self.style)
    }
}

impl gpui_kit::base::Disableable for MonoToggleChip {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl_styled!(MonoToggleChip);

impl RenderOnce for MonoToggleChip {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme.unwrap_or_else(|| ShellTheme::global(cx).theme);
        let focus_handle = self.focus_handle.clone().unwrap_or_else(|| {
            window
                .use_keyed_state(self.id.clone(), cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone()
        });
        let press_state = window.use_keyed_state((self.id.clone(), "press"), cx, |_, _| {
            MonoPressState::enter_and_space()
        });
        let focused = !self.disabled && focus_handle.is_focused(window);
        if !focused && press_state.read(cx).is_active() {
            press_state.update(cx, |s, _| {
                s.sync_focused(false);
            });
        }
        let disabled = self.disabled;
        let on_click_handlers = std::mem::take(&mut self.on_click_handlers);
        let on_press_cb = self.on_press_cb.take();
        let mouse_down_handlers = std::mem::take(&mut self.on_mouse_down_handlers);
        self.focus_handle = Some(focus_handle.clone());

        let mut btn = self.build_base(&theme);
        if !disabled {
            let fire: Option<ClickHandler> =
                (!on_click_handlers.is_empty() || on_press_cb.is_some()).then(|| {
                    let handlers = Rc::new(on_click_handlers);
                    Rc::new(move |ev: &ClickEvent, window: &mut Window, cx: &mut App| {
                        for h in handlers.iter() {
                            h(ev, window, cx);
                        }
                        if let Some(ref p) = on_press_cb {
                            p(window, cx);
                        }
                    }) as ClickHandler
                });
            let fire_click = fire.clone();
            let fire_kd = fire.clone();
            let fire_ku = fire;
            if let Some(fire_click) = fire_click {
                let fire_a11y = Rc::clone(&fire_click);
                btn = btn
                    .on_click(move |ev, window, cx| {
                        if !matches!(ev, ClickEvent::Keyboard(_)) {
                            fire_click(ev, window, cx);
                        }
                    })
                    .on_a11y_action(gpui_kit::accesskit::Action::Click, move |_, window, cx| {
                        fire_a11y(&ClickEvent::default(), window, cx);
                    });
            }
            let ps_down = press_state.clone();
            let ps_hover = press_state.clone();
            let ps_up = press_state.clone();
            let ps_out = press_state.clone();
            let ps_kd = press_state.clone();
            let ps_ku = press_state;
            let fh_ku = focus_handle;
            btn = btn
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
                    ps_out.update(cx, |s, _| {
                        s.on_pointer_up(false);
                    });
                    window.refresh();
                })
                .on_key_down(move |ev, window, cx| {
                    let key = ev.keystroke.key.as_str();
                    let unmod_key = !ev.keystroke.modifiers.modified()
                        && (key == "enter" || key == "space" || key == " ");
                    match ps_kd.update(cx, |s, _| s.on_key_down(ev)) {
                        PressActivation::Activate => {
                            window.prevent_default();
                            if let Some(ref fire) = fire_kd {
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
                        PressActivation::Ignored if unmod_key => {
                            window.prevent_default();
                        }
                        _ => {}
                    }
                })
                .on_key_up(move |ev, window, cx| {
                    let key = ev.keystroke.key.as_str();
                    let cur = fh_ku.is_focused(window);
                    match ps_ku.update(cx, |s, _| s.on_key_up(ev, cur)) {
                        PressActivation::Activate => {
                            window.prevent_default();
                            if let Some(ref fire) = fire_ku {
                                fire(&ClickEvent::default(), window, cx);
                            }
                            window.refresh();
                        }
                        PressActivation::Cancelled => {
                            window.prevent_default();
                            window.refresh();
                        }
                        _ => {
                            if !ev.keystroke.modifiers.modified() && (key == "space" || key == " ")
                            {
                                window.prevent_default();
                            }
                        }
                    }
                });
            for (button, handler) in mouse_down_handlers {
                btn = btn.on_mouse_down(button, move |ev, window, cx| handler(ev, window, cx));
            }
        }
        btn
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, IntoElement, Render, Role, TestAppContext, div, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;

    struct Chips {
        selected: bool,
        disabled: bool,
        theme: MonoTheme,
    }
    impl Render for Chips {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().p_4().flex().child(
                MonoButton::new("chip", "Filter")
                    .active_toggle(self.selected)
                    .size(ControlSize::Compact)
                    .icon(IconName::Funnel)
                    .build_base(&self.theme)
                    .disabled(self.disabled)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.selected = !view.selected;
                        cx.notify();
                    })),
            )
        }
    }

    #[gpui_kit::test]
    fn toggle_chip_reserves_its_border_and_preserves_disabled_and_keyboard_behavior(
        cx: &mut TestAppContext,
    ) {
        for preference in [ThemePreference::Light, ThemePreference::Dark] {
            cx.update(|cx| {
                rv_ui_kit::theme::init(cx);
                apply_theme_to_gpui(
                    ColorThemeId::ArchivalStone,
                    preference,
                    Locale::EnUs,
                    false,
                    UiFontSize::Default,
                    cx,
                );
            });
            let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, preference, false);
            let window = cx.open_window(size(px(240.), px(100.)), |_, _| Chips {
                selected: false,
                disabled: false,
                theme,
            });
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                let bounds = window.find("chip").bounds();
                assert_eq!(window.find("chip").role(), Some(Role::Button));
                assert_eq!(window.find("chip").checked(), Some(false));
                window.click("chip", cx);
                window.render_frame(cx);
                assert_eq!(window.find("chip").checked(), Some(true));
                assert_eq!(window.find("chip").bounds(), bounds);
                assert!(
                    window
                        .painted_quads()
                        .iter()
                        .any(|quad| quad.border_color == theme.accent.opacity(0.32))
                );
                assert!(
                    !window
                        .painted_quads()
                        .iter()
                        .any(|quad| quad.border_color == theme.focus)
                );
                window.press("tab", cx);
                window.press("space", cx);
                window.render_frame(cx);
                assert_eq!(window.find("chip").checked(), Some(false));
                assert!(
                    window
                        .painted_quads()
                        .iter()
                        .any(|quad| quad.border_color == theme.focus)
                );
            })
            .unwrap();
            window
                .update(cx, |view, _, cx| {
                    view.disabled = true;
                    cx.notify();
                })
                .unwrap();
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(window.find("chip").disabled(), Some(true));
                window.click("chip", cx);
                window.press("space", cx);
                assert_eq!(window.find("chip").checked(), Some(false));
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn toggle_chip_works_directly_as_into_element_with_disabled_and_focus(cx: &mut TestAppContext) {
        struct ElementChips {
            active: bool,
            theme: MonoTheme,
        }
        impl Render for ElementChips {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .p_4()
                    .flex()
                    .gap_2()
                    .child(
                        MonoToggleChip::new("el-chip", "Direct")
                            .theme(self.theme)
                            .selected(self.active)
                            .tooltip("Filter items")
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.active = !v.active;
                                cx.notify();
                            })),
                    )
                    .child(
                        MonoToggleChip::new("el-chip-off", "Locked")
                            .theme(self.theme)
                            .disabled(true),
                    )
                    .child(
                        MonoButton::icon_only("el-chip-icon", IconName::Play, "Play icon")
                            .active_toggle(self.active)
                            .theme(self.theme),
                    )
            }
        }
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                false,
                UiFontSize::Default,
                cx,
            );
        });
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, false);
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(280.), px(100.))),
            |_, cx| {
                cx.new(|_| ElementChips {
                    active: false,
                    theme,
                })
            },
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("el-chip").checked(), Some(false));
            assert_eq!(window.find("el-chip-off").disabled(), Some(true));
            assert_eq!(window.find("el-chip-icon").checked(), Some(false));
            window.click("el-chip", cx);
            window.render_frame(cx);
            assert_eq!(window.find("el-chip").checked(), Some(true));
            assert_eq!(window.find("el-chip-icon").checked(), Some(true));
        })
        .unwrap();
    }
}
