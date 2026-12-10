//! Shell modal dialog host built strictly on `gpui_kit::base::Dialog`.
//!
//! Uses `BaseDialog` + `DialogBackdrop` + `DialogPopup` directly because
//! `reelvox` mounts `gpui_kit::base::Root`, not `gpui_component::Root`.

use super::focus_scope::FocusScope;
use super::overlay_layer::{ActiveModalToken, ModalScopeElement, OverlayLayerRegistry};
use super::{MonoButton, MonoButtonVariant};
use crate::theme::MonoTheme;
use crate::theme::metrics;
use gpui_kit::assets::IconName;
use gpui_kit::base::input::Escape as InputEscape;
use gpui_kit::base::{
    Dialog as BaseDialog, DialogBackdrop, DialogPopup, Disableable as _, GlobalState,
    LogicalStyledExt, StyledExt as _, TestSupportExt, TestTextExt,
};
use gpui_kit::component::dialog::{DialogDescription, DialogHeader, DialogTitle};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnimationExt, AnyElement, App, ElementId, FocusHandle, Hsla, IntoElement, KeyDownEvent, Length,
    ParentElement, Pixels, RenderOnce, Role, SharedString, StyleRefinement, Styled,
    WeakFocusHandle, Window, div, px,
};
use rv_core::ElevationLevel;
use std::rc::Rc;

/// Width and corner radius of a modal dialog that does not set its own.
const DEFAULT_MODAL_WIDTH: Pixels = px(440.);
const DEFAULT_MODAL_RADIUS: f32 = rv_core::RADIUS_XL;

/// Backdrop colour follows the resolved surface theme (`MonoTheme::scrim`).
pub(crate) fn modal_scrim(theme: &MonoTheme) -> Hsla {
    theme.scrim
}

/// Uniform visual dim behind a floating drawer and its transparent dismiss target.
pub fn drawer_scrim(theme: &MonoTheme) -> impl IntoElement {
    div().absolute().inset_0().bg(theme.scrim_overlay)
}

/// Transparent dismiss target beside a non-modal drawer, paired with [`drawer_scrim`].
///
/// It fills the free space, dismisses the drawer on press and is not a [`ModalDialog`]: the
/// drawer keeps its live resize edge and no focus trap or Escape layer is installed, so the
/// drawer's host owns those.
pub fn drawer_backdrop(
    id: impl Into<gpui_kit::ElementId>,
    _theme: &MonoTheme,
    on_dismiss: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex_1()
        .h_full()
        .on_mouse_down(gpui_kit::MouseButton::Left, move |_, window, cx| {
            on_dismiss(window, cx)
        })
        .test_support()
}

type ModalActionCallback = Rc<dyn Fn(&mut Window, &mut App)>;
type ModalCanClose = Rc<dyn Fn() -> bool>;
type ModalKeyCallback = Rc<dyn Fn(&KeyDownEvent, &mut Window, &mut App)>;

fn has_nested_deferred_popover(cx: &App) -> bool {
    cx.try_global::<GlobalState>()
        .is_some_and(|_| GlobalState::is_in_deferred_context(cx))
}

/// Modal header pairing `DialogHeader`/`DialogTitle`/`DialogDescription`
/// with an optional RTL-mirrored close icon button.
#[derive(IntoElement)]
pub struct ModalHeader {
    title: SharedString,
    description: Option<SharedString>,
    close_id: Option<ElementId>,
    close_label: Option<SharedString>,
    close_disabled: bool,
    on_close: Option<ModalActionCallback>,
    theme: MonoTheme,
}

impl std::fmt::Debug for ModalHeader {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ModalHeader")
            .finish_non_exhaustive()
    }
}

impl ModalHeader {
    pub fn new(title: impl Into<SharedString>, theme: MonoTheme) -> Self {
        Self {
            title: title.into(),
            description: None,
            close_id: None,
            close_label: None,
            close_disabled: false,
            on_close: None,
            theme,
        }
    }

    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn close_button(
        mut self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        on_close: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.close_id = Some(id.into());
        self.close_label = Some(label.into());
        self.on_close = Some(Rc::new(on_close));
        self
    }

    pub fn close_disabled(mut self, disabled: bool) -> Self {
        self.close_disabled = disabled;
        self
    }
}

impl RenderOnce for ModalHeader {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let title = self.title;
        let description = self.description;

        let text_col = DialogHeader::new()
            .flex_1()
            .min_w(px(0.))
            .gap_1()
            .text_start(cx)
            .child(
                DialogTitle::new()
                    .text_size(metrics::FONT_SIZE_XL)
                    .text_color(theme.fg)
                    .child(title.clone().test_text(title)),
            )
            .when_some(description, |this, desc| {
                this.child(
                    DialogDescription::new()
                        .text_size(metrics::FONT_SIZE_SM)
                        .text_color(theme.fg_2)
                        .child(desc.clone().test_text(desc)),
                )
            });

        div()
            .flex_row_dir(cx)
            .items_start()
            .justify_between()
            .gap_2()
            .child(text_col)
            .when_some(
                self.close_id.zip(self.close_label),
                |this, (close_id, close_label)| {
                    let on_close = self.on_close;
                    this.child(
                        MonoButton::icon_only(close_id, IconName::X, close_label)
                            .variant(MonoButtonVariant::Ghost)
                            .build(&theme, cx)
                            .disabled(self.close_disabled)
                            .when_some(on_close, |btn, cb| {
                                btn.on_click(move |_, window, cx| cb(window, cx))
                            }),
                    )
                },
            )
    }
}

struct ModalFocusState {
    modal_token: Option<ActiveModalToken>,
    host_scope: FocusScope,
    card_scope: FocusScope,
    origin: Option<WeakFocusHandle>,
    was_open: bool,
}

/// Modal host built on `gpui_kit::base::Dialog`, `DialogBackdrop`,
/// and `DialogPopup`.
///
/// Owns scrim backdrop, occlusion, deferred Z-layering, focus capture/trap/restore,
/// Escape handling (deferring to any open nested popover first), optional backdrop
/// dismiss, and RTL-aware card chrome.
#[derive(IntoElement)]
pub struct ModalDialog {
    id: ElementId,
    theme: MonoTheme,
    open: bool,
    role: Role,
    accessibility_label: Option<SharedString>,
    layer: usize,
    topmost: bool,
    width: Option<Pixels>,
    max_width: Option<Length>,
    max_height: Option<Length>,
    radius: f32,
    backdrop_color: Hsla,
    close_on_escape: bool,
    close_on_backdrop_press: bool,
    nested_dimmed: bool,
    dismiss_below_y: Pixels,
    can_close: Option<ModalCanClose>,
    focus_handle: Option<FocusHandle>,
    initial_focus: Option<FocusHandle>,
    restore_focus_on_close: bool,
    title: Option<SharedString>,
    description: Option<SharedString>,
    close_button: Option<(ElementId, SharedString, bool)>,
    header: Option<AnyElement>,
    children: Vec<AnyElement>,
    footer: Option<AnyElement>,
    style: StyleRefinement,
    on_close: Option<ModalActionCallback>,
    on_key_down: Option<ModalKeyCallback>,
}

impl std::fmt::Debug for ModalDialog {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ModalDialog")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl ModalDialog {
    /// Standard modal dialog (`Role::Dialog`, dismisses on Escape and backdrop press).
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            theme,
            open: true,
            role: Role::Dialog,
            accessibility_label: None,
            layer: 0,
            topmost: true,
            width: Some(DEFAULT_MODAL_WIDTH),
            max_width: Some(gpui_kit::relative(0.92).into()),
            max_height: None,
            radius: DEFAULT_MODAL_RADIUS,
            backdrop_color: modal_scrim(&theme),
            close_on_escape: true,
            close_on_backdrop_press: true,
            nested_dimmed: false,
            dismiss_below_y: px(0.),
            can_close: None,
            focus_handle: None,
            initial_focus: None,
            restore_focus_on_close: true,
            title: None,
            description: None,
            close_button: None,
            header: None,
            children: Vec::new(),
            footer: None,
            style: StyleRefinement::default(),
            on_close: None,
            on_key_down: None,
        }
    }

    /// Alert modal dialog (`Role::AlertDialog`, backdrop click disabled by default).
    pub fn alert(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self::new(id, theme)
            .role(Role::AlertDialog)
            .close_on_backdrop_press(false)
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    pub fn role(mut self, role: Role) -> Self {
        self.role = role;
        self
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    pub fn layer(mut self, layer: usize) -> Self {
        self.layer = layer;
        self
    }

    /// Places this dialog on `layer = 1` above a primary layer-0 dialog when `true`.
    pub fn stacked(mut self, stacked: bool) -> Self {
        self.layer = usize::from(stacked);
        self
    }

    pub fn topmost(mut self, topmost: bool) -> Self {
        self.topmost = topmost;
        self
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width);
        self
    }

    pub fn width_auto(mut self) -> Self {
        self.width = None;
        self
    }

    pub fn max_width(mut self, max_width: impl Into<Length>) -> Self {
        self.max_width = Some(max_width.into());
        self
    }

    pub fn max_height(mut self, max_height: impl Into<Length>) -> Self {
        self.max_height = Some(max_height.into());
        self
    }

    pub fn radius(mut self, radius: f32) -> Self {
        self.radius = radius;
        self
    }

    pub fn backdrop_color(mut self, color: Hsla) -> Self {
        self.backdrop_color = color;
        self
    }

    pub fn close_on_escape(mut self, allow: bool) -> Self {
        self.close_on_escape = allow;
        self
    }

    pub fn close_on_backdrop_press(mut self, allow: bool) -> Self {
        self.close_on_backdrop_press = allow;
        self
    }

    /// Paints an inset scrim over this modal card so a stacked layer-1 modal reads above it.
    pub fn nested_dimmed(mut self, dimmed: bool) -> Self {
        self.nested_dimmed = dimmed;
        self
    }

    pub fn dismiss_below_y(mut self, y: Pixels) -> Self {
        self.dismiss_below_y = y;
        self
    }

    pub fn can_close(mut self, predicate: impl Fn() -> bool + 'static) -> Self {
        self.can_close = Some(Rc::new(predicate));
        self
    }

    pub fn focus_handle(mut self, handle: FocusHandle) -> Self {
        self.focus_handle = Some(handle);
        self
    }

    pub fn initial_focus(mut self, handle: FocusHandle) -> Self {
        self.initial_focus = Some(handle);
        self
    }

    pub fn restore_focus_on_close(mut self, restore: bool) -> Self {
        self.restore_focus_on_close = restore;
        self
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn close_button(
        mut self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        disabled: bool,
    ) -> Self {
        self.close_button = Some((id.into(), label.into(), disabled));
        self
    }

    pub fn header(mut self, header: impl IntoElement) -> Self {
        self.header = Some(header.into_any_element());
        self
    }

    pub fn footer(mut self, footer: impl IntoElement) -> Self {
        self.footer = Some(footer.into_any_element());
        self
    }

    pub fn on_close(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }

    pub fn on_key_down(
        mut self,
        handler: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_key_down = Some(Rc::new(handler));
        self
    }
}

impl Styled for ModalDialog {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for ModalDialog {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for ModalDialog {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let custom_card_focus = self.focus_handle.clone();
        let initial_focus = self.initial_focus.clone();
        let restore_focus_on_close = self.restore_focus_on_close;
        let open = self.open;

        let modal_state = window.use_keyed_state(
            SharedString::from(format!("modal-dialog-focus:{:?}", self.id)),
            cx,
            |_, cx| ModalFocusState {
                modal_token: None,
                host_scope: FocusScope::new(cx),
                card_scope: FocusScope::new(cx),
                origin: None,
                was_open: false,
            },
        );
        let (host_scope, card_scope) = modal_state.update(cx, |state, cx| {
            let card_scope = custom_card_focus
                .clone()
                .map(|root| FocusScope { root })
                .unwrap_or_else(|| state.card_scope.clone());
            if open && state.modal_token.is_none() {
                state.modal_token = Some(OverlayLayerRegistry::register_modal(window, cx));
            } else if !open {
                state.modal_token = None;
            }
            if open && !state.was_open {
                OverlayLayerRegistry::dismiss_background_overlays(window, cx);
                state.origin = window.focused(cx).map(|handle| handle.downgrade());
                let target = initial_focus.as_ref().unwrap_or(&card_scope.root);
                target.focus(window, cx);
            } else if !open && state.was_open && restore_focus_on_close {
                state
                    .host_scope
                    .restore_focus(state.origin.take(), window, cx);
            }
            state.was_open = open;
            (state.host_scope.clone(), card_scope)
        });

        if !open {
            return div().into_any_element();
        }

        let theme = self.theme;
        let aria_label = self.accessibility_label.or_else(|| self.title.clone());
        let can_close = self.can_close;
        let allow_close: Rc<dyn Fn() -> bool> = Rc::new({
            let can_close = can_close.clone();
            move || can_close.as_ref().is_none_or(|predicate| predicate())
        });
        let on_close = self.on_close;
        let on_key_down = self.on_key_down;
        let close_on_escape = self.close_on_escape;
        let topmost = self.topmost;

        let header = self.header.or_else(|| {
            self.title.map(|title| {
                let mut header = ModalHeader::new(title, theme);
                if let Some(desc) = self.description {
                    header = header.description(desc);
                }
                if let Some((close_id, close_label, disabled)) = self.close_button {
                    let on_close = on_close.clone();
                    let allow = allow_close.clone();
                    header = header
                        .close_button(close_id, close_label, move |window, cx| {
                            if allow()
                                && let Some(cb) = &on_close
                            {
                                cb(window, cx);
                            }
                        })
                        .close_disabled(disabled);
                }
                header.into_any_element()
            })
        });

        let card_focus = card_scope.root.clone();
        let key_scope = card_scope;
        let escape_dismiss: ModalActionCallback = Rc::new({
            let modal_state = modal_state.clone();
            let host_root = host_scope.root.clone();
            let card_root = card_focus.clone();
            let on_close = on_close.clone();
            move |window, cx| {
                if restore_focus_on_close
                    && (window.focused(cx).is_none()
                        || host_root.contains_focused(window, cx)
                        || card_root.contains_focused(window, cx))
                    && let Some(origin) = modal_state
                        .update(cx, |state, _| state.origin.take())
                        .and_then(|weak| weak.upgrade())
                {
                    origin.focus(window, cx);
                }
                if let Some(cb) = &on_close {
                    cb(window, cx);
                }
            }
        });
        let capture_escape_close = Rc::clone(&escape_dismiss);
        let capture_allow_close = allow_close.clone();
        let action_escape_close = Rc::clone(&escape_dismiss);
        let action_allow_close = allow_close.clone();

        let modal_id = self.id.clone();
        let nested_dimmed = self.nested_dimmed;
        let card = div()
            .id(self.id)
            .test_support()
            .relative()
            .role(self.role)
            .when_some(aria_label.clone(), |this, label| this.aria_label(label))
            .track_focus(&card_focus)
            .tab_group()
            .key_context("FocusTrap")
            .occlude()
            .text_start(cx)
            .when_some(self.width, |this, width| this.w(width))
            .when_some(self.max_width, |this, max_width| this.max_w(max_width))
            .when_some(self.max_height, |this, max_height| this.max_h(max_height))
            .p(metrics::SPACE_20)
            .bg(theme.bg_elev)
            .border_1()
            .border_color(theme.border_strong)
            .rounded(px(self.radius))
            .shadow(crate::elevation::elevation_shadows(
                ElevationLevel::Modal,
                &theme,
            ))
            .flex()
            .flex_col()
            .gap(metrics::SPACE_16)
            .capture_key_down(move |event, window, cx| {
                if topmost {
                    key_scope.trap_tab(&event.keystroke, window, cx);
                }
                if let Some(extra) = &on_key_down {
                    extra(event, window, cx);
                }
                if close_on_escape
                    && topmost
                    && event.keystroke.key == "escape"
                    && !has_nested_deferred_popover(cx)
                    && capture_allow_close()
                {
                    capture_escape_close(window, cx);
                    cx.stop_propagation();
                }
            })
            .on_action(move |_: &InputEscape, window, cx| {
                if close_on_escape
                    && topmost
                    && !has_nested_deferred_popover(cx)
                    && action_allow_close()
                {
                    action_escape_close(window, cx);
                    cx.stop_propagation();
                }
            })
            .when_some(header, |this, header| this.child(header))
            .children(self.children)
            .when_some(self.footer, |this, footer| this.child(footer))
            .when(nested_dimmed, |this| {
                this.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(self.radius))
                        .bg(theme.scrim.opacity(0.45))
                        .occlude(),
                )
            })
            .refine_style(&self.style);

        let animate = crate::motion::should_animate(cx);
        let card = if animate {
            card.with_animation(
                (modal_id.clone(), "modal-enter"),
                crate::motion::enter_animation(crate::motion::dur_base(), rv_core::EASE_OUT),
                |card, delta| {
                    card.opacity(delta)
                        .mt(metrics::MOTION_SLIDE_MD * (1.0 - delta))
                },
            )
            .into_any_element()
        } else {
            card.into_any_element()
        };
        let backdrop = DialogBackdrop::new()
            .absolute()
            .inset_0()
            .bg(self.backdrop_color);
        let backdrop = if animate {
            backdrop
                .with_animation(
                    (modal_id, "modal-backdrop"),
                    crate::motion::enter_animation(crate::motion::dur_base(), rv_core::EASE_OUT),
                    |backdrop, delta| backdrop.opacity(delta),
                )
                .into_any_element()
        } else {
            backdrop.into_any_element()
        };

        let cancel_allow = allow_close;
        let base_close = escape_dismiss;

        BaseDialog::new(cx)
            .open(true)
            .layer(self.layer, self.topmost)
            .focus_handle(host_scope.root)
            .when_some(aria_label, |this, label| this.accessibility_label(label))
            .close_on_escape(self.close_on_escape && self.topmost)
            .close_on_backdrop_press(self.close_on_backdrop_press && self.topmost)
            .dismiss_below_y(self.dismiss_below_y)
            .on_ok(|_, _, _| false)
            .on_cancel(move |_, _, cx| !has_nested_deferred_popover(cx) && cancel_allow())
            .request_close(move |_, window, cx| base_close(window, cx))
            .backdrop(backdrop)
            .popup(DialogPopup::new().child(ModalScopeElement::new(card)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::{MonoButton, MonoButtonSize, MonoButtonVariant};
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::component::dialog::DialogFooter;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use std::cell::Cell;

    struct DrawerHarness(Rc<Cell<usize>>);

    impl Render for DrawerHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
            let dismissals = self.0.clone();
            div()
                .relative()
                .size_full()
                .flex()
                .flex_row()
                .child(drawer_scrim(&theme))
                .child(drawer_backdrop(
                    "test-drawer-backdrop",
                    &theme,
                    move |_, _| {
                        dismissals.set(dismissals.get() + 1);
                    },
                ))
                .child(
                    div()
                        .id("test-drawer-panel")
                        .test_support()
                        .w(px(260.))
                        .h_full(),
                )
        }
    }

    #[gpui_kit::test]
    fn drawer_scrim_and_backdrop_dismiss_without_blocking_drawer_region(cx: &mut TestAppContext) {
        let dismissals = Rc::new(Cell::new(0));
        cx.update(gpui_kit::init);
        let (window, _) = crate::test_support::open_test_window(cx, None, |_, cx| {
            cx.new(|_| DrawerHarness(dismissals.clone()))
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("test-drawer-backdrop", cx);
            assert_eq!(dismissals.get(), 1);
            window.render_frame(cx);
            window.click("test-drawer-panel", cx);
            assert_eq!(dismissals.get(), 1);
        })
        .expect("update drawer test window");
    }

    struct ModalHarness {
        open: bool,
        alert: bool,
        close_on_backdrop: bool,
        can_close: bool,
        stacked_open: bool,
        close_count: Rc<Cell<usize>>,
        trigger_focus: FocusHandle,
        first_btn_focus: FocusHandle,
        stacked_focus: FocusHandle,
        theme: MonoTheme,
    }

    impl Render for ModalHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let close_count = Rc::clone(&self.close_count);
            let can_close = self.can_close;
            let theme = self.theme;
            let view = cx.entity();
            let stacked_open = self.stacked_open;

            let mut modal = if self.alert {
                ModalDialog::alert("test-modal", theme)
            } else {
                ModalDialog::new("test-modal", theme)
            }
            .open(self.open)
            .topmost(!stacked_open)
            .title("Inspect Metadata")
            .description("Review metadata before applying.")
            .initial_focus(self.first_btn_focus.clone())
            .close_on_backdrop_press(self.close_on_backdrop)
            .can_close(move || can_close)
            .on_close({
                let view = view.clone();
                let close_count = Rc::clone(&close_count);
                move |_, cx| {
                    close_count.set(close_count.get() + 1);
                    view.update(cx, |this, cx| {
                        this.open = false;
                        cx.notify();
                    });
                }
            })
            .footer(
                DialogFooter::new()
                    .child(
                        MonoButton::new("modal-first-btn", "Cancel")
                            .size(MonoButtonSize::Md)
                            .build(&theme, cx)
                            .track_focus(&self.first_btn_focus),
                    )
                    .child(
                        MonoButton::new("modal-second-btn", "Confirm")
                            .variant(MonoButtonVariant::Primary)
                            .size(MonoButtonSize::Md)
                            .build(&theme, cx),
                    ),
            );
            modal = modal.child(div().id("modal-body").child("Body text"));

            div()
                .id("modal-harness-root")
                .test_support()
                .size_full()
                .child(
                    MonoButton::new("modal-trigger", "Open")
                        .size(MonoButtonSize::Md)
                        .build(&theme, cx)
                        .track_focus(&self.trigger_focus)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open = true;
                            cx.notify();
                        })),
                )
                .child(modal)
                .child(
                    ModalDialog::new("stacked-modal", theme)
                        .open(stacked_open)
                        .stacked(true)
                        .title("Nested Confirmation")
                        .initial_focus(self.stacked_focus.clone())
                        .on_close({
                            let view = view;
                            move |_, cx| {
                                view.update(cx, |this, cx| {
                                    this.stacked_open = false;
                                    cx.notify();
                                });
                            }
                        })
                        .footer(
                            DialogFooter::new().child(
                                MonoButton::new("stacked-ok", "Done")
                                    .variant(MonoButtonVariant::Primary)
                                    .size(MonoButtonSize::Md)
                                    .build(&theme, cx)
                                    .track_focus(&self.stacked_focus),
                            ),
                        ),
                )
        }
    }

    fn init_modal_test(
        cx: &mut TestAppContext,
        rtl: bool,
    ) -> (gpui_kit::Entity<ModalHarness>, gpui_kit::AnyWindowHandle) {
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        let close_count = Rc::new(Cell::new(0));
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            let locale = if rtl { Locale::Ar } else { Locale::EnUs };
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                locale,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, entity) =
            crate::test_support::open_test_window(cx, Some(size(px(800.), px(600.))), |_, cx| {
                cx.new(|cx| ModalHarness {
                    open: false,
                    alert: false,
                    close_on_backdrop: true,
                    can_close: true,
                    stacked_open: false,
                    close_count,
                    trigger_focus: cx.focus_handle(),
                    first_btn_focus: cx.focus_handle(),
                    stacked_focus: cx.focus_handle(),
                    theme,
                })
            });
        (entity, window)
    }

    #[gpui_kit::test]
    fn modal_dialog_focus_trap_escape_backdrop_and_restore(cx: &mut TestAppContext) {
        let (entity, window) = init_modal_test(cx, false);
        let trigger_focus = cx.update(|cx| entity.read(cx).trigger_focus.clone());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            trigger_focus.focus(window, cx);
            window.render_frame(cx);
            assert_eq!(window.find("modal-trigger").focused(), Some(true));

            window.click("modal-trigger", cx);
            window.render_frame(cx);
            assert!(window.find("test-modal").visible());
            assert_eq!(window.find("test-modal").role(), Some(Role::Dialog));
            assert_eq!(window.find("modal-first-btn").focused(), Some(true));

            // Focus trap wraps cleanly across dialog actions only.
            window.press("tab", cx);
            assert_eq!(window.find("modal-second-btn").focused(), Some(true));
            window.press("tab", cx);
            assert_eq!(window.find("modal-first-btn").focused(), Some(true));
            window.press("shift-tab", cx);
            assert_eq!(window.find("modal-second-btn").focused(), Some(true));

            // Escape closes and restores focus to trigger.
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(window.try_find("test-modal").is_none());
            assert_eq!(window.find("modal-trigger").focused(), Some(true));
        })
        .unwrap();

        // AlertDialog + backdrop dismiss behavior.
        cx.update(|cx| {
            entity.update(cx, |h, cx| {
                h.alert = true;
                h.close_on_backdrop = false;
                h.open = true;
                cx.notify();
            });
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("test-modal").role(), Some(Role::AlertDialog));
            window.click_at("modal-harness-root", gpui_kit::point(px(4.), px(4.)), cx);
            window.render_frame(cx);
            assert!(window.find("test-modal").visible());
        })
        .unwrap();

        // Backdrop dismiss allowed + can_close veto.
        cx.update(|cx| {
            entity.update(cx, |h, cx| {
                h.close_on_backdrop = true;
                h.can_close = false;
                cx.notify();
            });
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click_at("modal-harness-root", gpui_kit::point(px(4.), px(4.)), cx);
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(window.find("test-modal").visible());
        })
        .unwrap();

        cx.update(|cx| {
            entity.update(cx, |h, cx| {
                h.can_close = true;
                cx.notify();
            });
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click_at("modal-harness-root", gpui_kit::point(px(4.), px(4.)), cx);
            window.render_frame(cx);
            assert!(window.try_find("test-modal").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn modal_dialog_stacked_layer_and_rtl_layout(cx: &mut TestAppContext) {
        let (entity, window) = init_modal_test(cx, true);
        cx.update(|cx| {
            entity.update(cx, |h, cx| {
                h.open = true;
                h.stacked_open = true;
                cx.notify();
            });
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("test-modal").visible());
            assert!(window.find("stacked-modal").visible());
            // Topmost stacked dialog receives focus and dismisses first on Escape.
            assert_eq!(window.find("stacked-ok").focused(), Some(true));
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(window.try_find("stacked-modal").is_none());
            assert!(window.find("test-modal").visible());
        })
        .unwrap();
    }

    struct OverlayHarness {
        modal: bool,
        anchored: bool,
        context: bool,
        nested: bool,
        theme: MonoTheme,
    }

    impl Render for OverlayHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            use crate::components::{AnchoredPopover, ContextPopup};
            let view = cx.entity();
            let popover = AnchoredPopover::new("background-popover", self.theme)
                .open(self.anchored)
                .anchor_bounds(gpui_kit::Bounds::new(
                    gpui_kit::point(px(20.), px(20.)),
                    size(px(80.), px(20.)),
                ))
                .on_close({
                    let view = view.clone();
                    move |_, cx| {
                        view.update(cx, |h, cx| {
                            h.anchored = false;
                            cx.notify();
                        })
                    }
                })
                .child("Background popover");
            let context = ContextPopup::new(
                "background-context",
                gpui_kit::point(px(20.), px(140.)),
                self.theme,
            )
            .open(self.context)
            .on_close({
                let view = view.clone();
                move |_, cx| {
                    view.update(cx, |h, cx| {
                        h.context = false;
                        cx.notify();
                    })
                }
            })
            .child("Background context");
            let modal = ModalDialog::new("overlay-modal", self.theme)
                .open(self.modal)
                .w(px(340.))
                .on_close({
                    let view = view.clone();
                    move |_, cx| {
                        view.update(cx, |h, cx| {
                            h.modal = false;
                            cx.notify();
                        })
                    }
                })
                .child("Modal body")
                .child(
                    AnchoredPopover::new("nested-popover", self.theme)
                        .open(self.nested)
                        .trigger(
                            div()
                                .id("nested-trigger")
                                .test_support()
                                .child("Nested trigger"),
                        )
                        .on_close(move |_, cx| {
                            view.update(cx, |h, cx| {
                                h.nested = false;
                                cx.notify();
                            })
                        })
                        .child("Nested popover body"),
                );
            div().size_full().child(popover).child(context).child(modal)
        }
    }

    fn overlay_window(
        cx: &mut TestAppContext,
    ) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<OverlayHarness>) {
        cx.update(|cx| {
            if !cx.has_global::<GlobalState>() {
                gpui_kit::init(cx);
            }
            cx.set_reduce_motion(true);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        crate::test_support::open_test_window(cx, None, |_, cx| {
            cx.new(|_| OverlayHarness {
                modal: false,
                anchored: false,
                context: false,
                nested: false,
                theme: MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true),
            })
        })
    }

    #[gpui_kit::test]
    fn modal_dismisses_background_overlays_and_first_escape_closes(cx: &mut TestAppContext) {
        let (handle, view) = overlay_window(cx);
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |h, cx| {
                h.anchored = true;
                h.context = true;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.find("background-popover").visible());
            assert!(window.find("background-context").visible());
            view.update(cx, |h, cx| {
                h.modal = true;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("background-popover").is_none());
            assert!(window.try_find("background-context").is_none());
            assert!(window.find("overlay-modal").visible());
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            assert!(!view.read(cx).anchored);
            assert!(!view.read(cx).context);
            window.press("escape", cx);
            assert!(window.try_find("overlay-modal").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn modal_blocks_background_overlays_opened_in_the_same_frame(cx: &mut TestAppContext) {
        let (handle, view) = overlay_window(cx);
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |h, cx| {
                h.anchored = true;
                h.context = true;
                h.modal = true;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("background-popover").is_none());
            assert!(window.try_find("background-context").is_none());
            assert!(window.find("overlay-modal").visible());
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            assert!(!view.read(cx).anchored);
            assert!(!view.read(cx).context);
            window.press("escape", cx);
            assert!(window.try_find("overlay-modal").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn modal_scope_preserves_nested_popover_and_escape_order(cx: &mut TestAppContext) {
        let (handle, view) = overlay_window(cx);
        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |h, cx| {
                h.modal = true;
                cx.notify();
            });
            window.render_frame(cx);
            view.update(cx, |h, cx| {
                h.nested = true;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.find("nested-popover").visible());

            window.press("escape", cx);
            assert!(window.try_find("nested-popover").is_none());
            assert!(window.find("overlay-modal").visible());
            window.press("escape", cx);
            assert!(window.try_find("overlay-modal").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn modal_enter_animates_and_unmounts_synchronously_on_close(cx: &mut TestAppContext) {
        let (entity, window) = init_modal_test(cx, false);
        cx.update(|cx| cx.set_reduce_motion(false));
        cx.update(|cx| {
            entity.update(cx, |harness, cx| {
                harness.open = true;
                cx.notify();
            });
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("test-modal").is_some(),
                "the modal mounts on the first frame"
            );
            assert!(
                window.simulate_next_frame(cx) > 0,
                "the modal enter animation must schedule frames"
            );
        })
        .unwrap();

        cx.update(|cx| {
            entity.update(cx, |harness, cx| {
                harness.open = false;
                cx.notify();
            });
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("test-modal").is_none(),
                "closing unmounts synchronously instead of animating out"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn modal_does_not_dismiss_popover_in_another_window(cx: &mut TestAppContext) {
        let (a, modal) = overlay_window(cx);
        let (b, background) = overlay_window(cx);
        cx.update_window(b, |_, window, cx| {
            background.update(cx, |h, cx| {
                h.anchored = true;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.find("background-popover").visible());
        })
        .unwrap();
        cx.update_window(a, |_, window, cx| {
            modal.update(cx, |h, cx| {
                h.modal = true;
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.find("overlay-modal").visible());
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(b, |_, window, cx| {
            window.render_frame(cx);
            assert!(background.read(cx).anchored);
            assert!(window.find("background-popover").visible());
        })
        .unwrap();
    }
}
