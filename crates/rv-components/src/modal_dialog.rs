//! Shell modal dialog host built strictly on `gpui_kit::base::Dialog`.
//!
//! Uses `BaseDialog` + `DialogBackdrop` + `DialogPopup` directly on `gpui_kit::base::Root`.

use super::{MonoButton, MonoButtonVariant};
use gpui_kit::base::input::Escape as InputEscape;
use gpui_kit::base::{
    Dialog as BaseDialog, DialogBackdrop, DialogDescription, DialogPopup, DialogTitle, GlobalState,
    LayoutDirection, LogicalStyledExt, Positioner, StyledExt as _, TestSupportExt, TestTextExt,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnimationExt, AnyElement, App, BoxShadow, ElementId, FocusHandle, Hsla, IntoElement,
    KeyDownEvent, Length, ParentElement, Pixels, Point, RenderOnce, Role, SharedString,
    StyleRefinement, Styled, WeakFocusHandle, Window, div, px,
};
use rv_core::ElevationLevel;
use rv_ui_kit::cdk::a11y::{FocusTrap, FocusTrapToken};
use rv_ui_kit::cdk::dialog::CdkDrawerBackdrop;
use rv_ui_kit::cdk::overlay::{
    ModalScopeElement, OverlayBackdrop, OverlayBackdropMode, OverlayId, OverlayKind,
    OverlayRegistry, OverlayToken, ScrollStrategy,
};
use rv_ui_kit::cdk::portal::ElementPortal;
use rv_ui_kit::icon::IconName;
use rv_ui_kit::theme::MonoTheme;
use rv_ui_kit::theme::metrics;
use std::rc::Rc;

/// Width and corner radius of a modal dialog that does not set its own.
const DEFAULT_MODAL_WIDTH: Pixels = px(440.);
const DEFAULT_MODAL_RADIUS: f32 = rv_core::RADIUS_2XL;
const MODAL_CARD_SHADOW_MIN_ALPHA: f32 = 0.55;
const MODAL_CARD_SHADOW_RANGE_ALPHA: f32 = 0.45;
const EXIT_OVERLAY_PRIORITY: usize = 10;

/// Modality behavior for [`ModalDialog`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModalMode {
    /// Full modal: backdrop scrim, background occlusion/dismissal, A11y `modal`, and Tab trap.
    #[default]
    Modal,
    /// Traps keyboard Tab focus and Escape inside the dialog without blocking outside pointer hits.
    TrapFocus,
    /// Floating non-modal dialog: no backdrop, no focus trap, and background clicks pass through.
    Modeless,
}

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
    CdkDrawerBackdrop::new()
        .id(id)
        .mode(OverlayBackdropMode::Transparent)
        .scroll_strategy(ScrollStrategy::Block)
        .close_on_press(true)
        .on_dismiss(on_dismiss)
        .relative()
        .w_auto()
        .flex_1()
        .h_full()
}

type ModalActionCallback = Rc<dyn Fn(&mut Window, &mut App)>;
type ModalCanClose = Rc<dyn Fn() -> bool>;
type ModalKeyCallback = Rc<dyn Fn(&KeyDownEvent, &mut Window, &mut App)>;

fn has_nested_deferred_popover(cx: &App) -> bool {
    cx.try_global::<GlobalState>()
        .is_some_and(|_| GlobalState::is_in_deferred_context(cx))
}

fn scaled_modal_shadows(theme: &MonoTheme, progress: f32) -> Vec<BoxShadow> {
    let alpha_scale =
        MODAL_CARD_SHADOW_MIN_ALPHA + MODAL_CARD_SHADOW_RANGE_ALPHA * progress.clamp(0.0, 1.0);
    rv_ui_kit::elevation::elevation_shadows(ElevationLevel::Modal, theme)
        .into_iter()
        .map(|mut shadow| {
            shadow.color = shadow.color.opacity(alpha_scale);
            shadow
        })
        .collect()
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

impl_debug_non_exhaustive!(ModalHeader);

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

        let text_col = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .gap_1()
            .text_start(cx)
            .child(
                DialogTitle::new()
                    .text_size(metrics::FONT_SIZE_XL)
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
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

/// Pure-GPUI RTL-mirrored action row for dialog footers.
#[derive(Default, IntoElement)]
pub struct ModalFooter {
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl_debug_non_exhaustive!(ModalFooter);

impl ModalFooter {
    pub fn new() -> Self {
        Self::default()
    }
}

impl_styled!(ModalFooter);
impl_parent_element!(ModalFooter);

impl RenderOnce for ModalFooter {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let rtl = LayoutDirection::global(cx).is_rtl();
        div()
            .w_full()
            .flex_row_dir(cx)
            .when(rtl, |row| row.justify_start())
            .when(!rtl, |row| row.justify_end())
            .items_center()
            .gap(metrics::SPACE_8)
            .refine_style(&self.style)
            .children(self.children)
    }
}

struct ModalFocusState {
    overlay_id: OverlayId,
    stack_token: Option<OverlayToken>,
    scope_token: Option<FocusTrapToken>,
    host_scope: FocusTrap,
    card_scope: FocusTrap,
    origin: Option<WeakFocusHandle>,
    was_open: bool,
}

/// Modal host built on `gpui_kit::base::Dialog`, `DialogBackdrop`,
/// and `DialogPopup`.
///
/// Owns scrim backdrop, occlusion, `OverlayStack` auto-depth & child-modal dimming, focus
/// capture/trap/restore, Escape handling (deferring to any open tooltip or nested popover
/// first), optional backdrop dismiss, and RTL-aware card chrome.
#[derive(IntoElement)]
pub struct ModalDialog {
    id: ElementId,
    theme: MonoTheme,
    open: bool,
    mode: ModalMode,
    animated_exit: bool,
    role: Role,
    accessibility_label: Option<SharedString>,
    layer_override: Option<usize>,
    topmost_override: Option<bool>,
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

impl_debug_non_exhaustive!(ModalDialog, id);

impl ModalDialog {
    /// Standard modal dialog (`Role::Dialog`, dismisses on Escape and backdrop press).
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            theme,
            open: true,
            mode: ModalMode::Modal,
            animated_exit: false,
            role: Role::Dialog,
            accessibility_label: None,
            layer_override: None,
            topmost_override: None,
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

    builder_setters! {
        open: bool;
        mode: ModalMode;
        /// Enables non-blocking `140 ms` `EASE_EXIT` card & backdrop fade when `open` turns `false`.
        animated_exit: bool;
        role: Role;
        opt_into accessibility_label: SharedString;
        opt width: Pixels;
        opt_into max_width: Length;
        opt_into max_height: Length;
        radius: f32;
        backdrop_color: Hsla;
        close_on_escape: bool;
        close_on_backdrop_press: bool;
        /// Paints an inset scrim over this modal card so a stacked layer-1 modal reads above it.
        nested_dimmed: bool;
        dismiss_below_y: Pixels;
        opt_rc can_close: () -> bool;
        opt focus_handle: FocusHandle;
        opt initial_focus: FocusHandle;
        restore_focus_on_close: bool;
        opt_into title: SharedString;
        opt_into description: SharedString;
        opt_el header;
        opt_el footer;
        opt_rc on_close: (&mut Window, &mut App);
        opt_rc on_key_down: (&KeyDownEvent, &mut Window, &mut App);
    }

    /// Explicit dialog stack layer override (auto-derived via `OverlayStack` when omitted).
    pub fn layer(mut self, layer: usize) -> Self {
        self.layer_override = Some(layer);
        self
    }

    /// Explicit topmost override (auto-derived via `OverlayStack` when omitted).
    pub fn topmost(mut self, topmost: bool) -> Self {
        self.topmost_override = Some(topmost);
        self
    }

    /// Places this dialog on `layer = 1` above a primary layer-0 dialog when `true`.
    pub fn stacked(mut self, stacked: bool) -> Self {
        self.layer_override = Some(usize::from(stacked));
        self
    }

    pub fn width_auto(mut self) -> Self {
        self.width = None;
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
        let mode = self.mode;
        let kind = match mode {
            ModalMode::Modal => OverlayKind::Modal,
            ModalMode::TrapFocus => OverlayKind::TrapFocus,
            ModalMode::Modeless => OverlayKind::Modeless,
        };
        let layer_override = self.layer_override;
        let topmost_override = self.topmost_override;

        let modal_state = window.use_keyed_state(
            SharedString::from(format!("modal-dialog-focus:{:?}", self.id)),
            cx,
            |_, cx| ModalFocusState {
                overlay_id: OverlayRegistry::next_overlay_id(cx),
                stack_token: None,
                scope_token: None,
                host_scope: FocusTrap::new(cx),
                card_scope: FocusTrap::new(cx),
                origin: None,
                was_open: false,
            },
        );

        let needs_sync = open || modal_state.read(cx).was_open;
        let (overlay_id, host_scope, card_scope) = if needs_sync {
            modal_state.update(cx, |state, cx| {
                let card_scope = custom_card_focus
                    .clone()
                    .map(FocusTrap::with_root)
                    .unwrap_or_else(|| state.card_scope.clone());
                if open {
                    state.stack_token = Some(OverlayRegistry::push_overlay(
                        window,
                        state.overlay_id,
                        kind,
                        None,
                        layer_override,
                        topmost_override,
                        Some(card_scope.root.downgrade()),
                        cx,
                    ));
                    if mode != ModalMode::Modeless && state.scope_token.is_none() {
                        state.scope_token = Some(card_scope.push_active(window, cx));
                    }
                } else {
                    // Release stack, modality, occlusion, and focus trap synchronously on close.
                    state.stack_token = None;
                    state.scope_token = None;
                    OverlayRegistry::set_overlay_exiting(window, state.overlay_id, true, cx);
                    OverlayRegistry::remove_overlay(window, state.overlay_id, cx);
                }

                if open && !state.was_open {
                    if mode == ModalMode::Modal {
                        OverlayRegistry::dismiss_background_overlays(window, cx);
                    }
                    state.origin = window.focused(cx).map(|handle| handle.downgrade());
                    if let Some(target) = initial_focus.as_ref() {
                        target.focus(window, cx);
                    } else {
                        card_scope.root.focus(window, cx);
                        if custom_card_focus.is_none() {
                            let scope_probe = card_scope.clone();
                            let root_handle = card_scope.root.clone();
                            window.defer(cx, move |window, cx| {
                                if window.focused(cx).as_ref() == Some(&root_handle) {
                                    scope_probe.focus_first_tabbable(window, cx);
                                }
                            });
                        }
                    }
                } else if !open && state.was_open && restore_focus_on_close {
                    state
                        .host_scope
                        .restore_focus_once(&mut state.origin, window, cx);
                }
                state.was_open = open;
                (state.overlay_id, state.host_scope.clone(), card_scope)
            })
        } else {
            let state = modal_state.read(cx);
            let card_scope = custom_card_focus
                .clone()
                .map(FocusTrap::with_root)
                .unwrap_or_else(|| state.card_scope.clone());
            (state.overlay_id, state.host_scope.clone(), card_scope)
        };

        let presence = if self.animated_exit {
            Some(rv_ui_kit::motion::sample_presence(
                (self.id.clone(), "modal-presence"),
                open,
                rv_ui_kit::motion::transition_base(),
                rv_ui_kit::motion::transition_modal_exit(),
                window,
                cx,
            ))
        } else {
            None
        };

        if !open {
            let Some(sample) = presence.filter(|sample| sample.should_render()) else {
                return div().into_any_element();
            };
            // Non-blocking exiting shell: purely visual fade & micro-slide with zero hit/key/focus lock.
            let theme = self.theme;
            let aria_label = self.accessibility_label.or_else(|| self.title.clone());
            let header = self.header.or_else(|| {
                self.title.map(|title| {
                    let mut hdr = ModalHeader::new(title, theme);
                    if let Some(desc) = self.description {
                        hdr = hdr.description(desc);
                    }
                    hdr.into_any_element()
                })
            });
            let progress = sample.progress.clamp(0.0, 1.0);
            let exit_slide = metrics::MOTION_SLIDE_MD * (1.0 - progress);
            let viewport = window.viewport_size();
            let card = div()
                .id(self.id)
                .test_support()
                .relative()
                .role(self.role)
                .when_some(aria_label, |this, label| this.aria_label(label))
                .text_start(cx)
                .when_some(self.width, |this, width| this.w(width))
                .when_some(self.max_width, |this, max_width| this.max_w(max_width))
                .when_some(self.max_height, |this, max_height| this.max_h(max_height))
                .p(metrics::SPACE_20)
                .bg(theme.bg_elev)
                .border_1()
                .border_color(theme.border_strong)
                .rounded(px(self.radius))
                .shadow(scaled_modal_shadows(&theme, progress))
                .flex()
                .flex_col()
                .gap(metrics::SPACE_16)
                .opacity(progress)
                .mt(exit_slide)
                .when_some(header, |this, header| this.child(header))
                .children(self.children)
                .when_some(self.footer, |this, footer| this.child(footer))
                .refine_style(&self.style);

            let exit_content = Positioner::corner(Anchor::TopLeft, Point::default())
                .margin(px(0.))
                .child(
                    div()
                        .w(viewport.width)
                        .h(viewport.height)
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(mode == ModalMode::Modal, |this| {
                            this.child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .bg(self.backdrop_color)
                                    .opacity(progress),
                            )
                        })
                        .child(card),
                );
            return ElementPortal::new(exit_content)
                .priority(EXIT_OVERLAY_PRIORITY)
                .build(window);
        }

        let resolved_layer = OverlayRegistry::modal_depth(window, overlay_id, cx);
        let topmost = match mode {
            ModalMode::Modeless => false,
            _ => OverlayRegistry::is_topmost_modal(window, overlay_id, cx),
        };
        let nested_dimmed = self.nested_dimmed
            || (mode == ModalMode::Modal
                && OverlayRegistry::has_child_modal(window, overlay_id, cx));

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
        let escape_host_scope = host_scope.clone();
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
                {
                    let mut origin = modal_state.update(cx, |state, _| state.origin.take());
                    escape_host_scope.restore_focus_once(&mut origin, window, cx);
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
        let card = div()
            .id(self.id)
            .test_support()
            .relative()
            .role(self.role)
            .when_some(aria_label.clone(), |this, label| this.aria_label(label))
            .track_focus(&card_focus)
            .when(mode != ModalMode::Modeless, |this| {
                this.tab_group().key_context("FocusTrap")
            })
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
            .shadow(rv_ui_kit::elevation::elevation_shadows(
                ElevationLevel::Modal,
                &theme,
            ))
            .flex()
            .flex_col()
            .gap(metrics::SPACE_16)
            .capture_key_down(move |event, window, cx| {
                let is_topmost_target = if mode == ModalMode::Modeless {
                    OverlayRegistry::is_topmost_overlay(window, overlay_id, cx)
                } else {
                    OverlayRegistry::is_topmost_modal(window, overlay_id, cx)
                };
                if mode != ModalMode::Modeless && is_topmost_target {
                    key_scope.trap_tab(&event.keystroke, window, cx);
                }
                if let Some(extra) = &on_key_down {
                    extra(event, window, cx);
                }
                if close_on_escape && event.keystroke.key == "escape" {
                    if OverlayRegistry::dismiss_active_tooltip_if_visible(window, cx) {
                        cx.stop_propagation();
                        return;
                    }
                    if is_topmost_target
                        && !has_nested_deferred_popover(cx)
                        && !OverlayRegistry::has_descendant_overlay(window, overlay_id, cx)
                        && capture_allow_close()
                    {
                        capture_escape_close(window, cx);
                        cx.stop_propagation();
                    }
                }
            })
            .on_action(move |_: &InputEscape, window, cx| {
                let is_topmost_target = if mode == ModalMode::Modeless {
                    OverlayRegistry::is_topmost_overlay(window, overlay_id, cx)
                } else {
                    OverlayRegistry::is_topmost_modal(window, overlay_id, cx)
                };
                if close_on_escape {
                    if OverlayRegistry::dismiss_active_tooltip_if_visible(window, cx) {
                        cx.stop_propagation();
                        return;
                    }
                    if is_topmost_target
                        && !has_nested_deferred_popover(cx)
                        && !OverlayRegistry::has_descendant_overlay(window, overlay_id, cx)
                        && action_allow_close()
                    {
                        action_escape_close(window, cx);
                        cx.stop_propagation();
                    }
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

        let animate = rv_ui_kit::motion::should_animate(cx);
        let card = if animate {
            card.with_animation(
                (modal_id.clone(), "modal-enter"),
                rv_ui_kit::motion::enter_animation(
                    rv_ui_kit::motion::dur_base(),
                    rv_core::EASE_CRISP,
                ),
                move |card, delta| {
                    card.opacity(delta)
                        .mt(metrics::MOTION_SLIDE_MD * (1.0 - delta))
                        .shadow(scaled_modal_shadows(&theme, delta))
                },
            )
            .into_any_element()
        } else {
            card.into_any_element()
        };

        if mode == ModalMode::Modeless {
            let viewport = window.viewport_size();
            let modeless_content = Positioner::corner(Anchor::TopLeft, Point::default())
                .margin(px(0.))
                .child(
                    div()
                        .w(viewport.width)
                        .h(viewport.height)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(ModalScopeElement::with_overlay(overlay_id, false, card)),
                );
            return ElementPortal::new(modeless_content)
                .priority(EXIT_OVERLAY_PRIORITY + resolved_layer)
                .build(window);
        }

        let cancel_allow = allow_close.clone();
        let base_close = Rc::clone(&escape_dismiss);
        let backdrop_allow = allow_close;
        let backdrop_close = escape_dismiss;
        // CRITICAL: Pass `close_on_backdrop_press(false)` to BaseDialog so BaseDialog's un-occluded
        // mouse listener never bypasses or conflicts with our `.occlude()` OverlayBackdrop shield;
        // OverlayBackdrop owns backdrop dismissal, pointer/hover occlusion, and scroll blocking
        // across EVERY modal layer (root layer 0 + stacked layer > 0 + AlertDialog).
        let mut dialog = BaseDialog::new(cx)
            .open(true)
            .layer(resolved_layer, topmost)
            .focus_handle(host_scope.root)
            .when_some(aria_label, |this, label| this.accessibility_label(label))
            .close_on_escape(self.close_on_escape && topmost)
            .close_on_backdrop_press(false)
            .dismiss_below_y(self.dismiss_below_y)
            .on_ok(|_, _, _| false)
            .on_cancel(move |_, window, cx| {
                !OverlayRegistry::dismiss_active_tooltip_if_visible(window, cx)
                    && !has_nested_deferred_popover(cx)
                    && !OverlayRegistry::has_descendant_overlay(window, overlay_id, cx)
                    && OverlayRegistry::is_topmost_modal(window, overlay_id, cx)
                    && cancel_allow()
            })
            .request_close(move |_, window, cx| base_close(window, cx))
            .popup(DialogPopup::new().child(ModalScopeElement::with_overlay(
                overlay_id,
                mode == ModalMode::Modal,
                card,
            )));

        if mode == ModalMode::Modal {
            let paint_scrim = resolved_layer == 0;
            let backdrop_shield_id = SharedString::from(format!("{:?}:backdrop-shield", modal_id));
            let backdrop_shield = OverlayBackdrop::new()
                .id(backdrop_shield_id)
                .mode(OverlayBackdropMode::Transparent)
                .dismiss_below_y(self.dismiss_below_y)
                .scroll_strategy(ScrollStrategy::Block)
                .dismiss_on_press(self.close_on_backdrop_press && topmost)
                .dismiss_on_any_button(false)
                .can_dismiss(move |window, cx| {
                    !has_nested_deferred_popover(cx)
                        && !OverlayRegistry::has_descendant_overlay(window, overlay_id, cx)
                        && OverlayRegistry::is_topmost_modal(window, overlay_id, cx)
                        && backdrop_allow()
                })
                .on_dismiss(move |window, cx| {
                    backdrop_close(window, cx);
                });
            let backdrop = DialogBackdrop::new()
                .absolute()
                .inset_0()
                .when(paint_scrim, |b| b.bg(self.backdrop_color))
                .child(backdrop_shield);
            let backdrop = if animate && paint_scrim {
                backdrop
                    .with_animation(
                        (modal_id, "modal-backdrop"),
                        rv_ui_kit::motion::enter_animation(
                            rv_ui_kit::motion::dur_micro(),
                            rv_core::EASE_OUT,
                        ),
                        |backdrop, delta| backdrop.opacity(delta),
                    )
                    .into_any_element()
            } else {
                backdrop.into_any_element()
            };
            dialog = dialog.backdrop(backdrop);
        }

        dialog.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ControlSize, MonoButton, MonoButtonVariant};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, Render, TestAppContext, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::Cell;

    struct DrawerHarness(Rc<Cell<usize>>);

    impl Render for DrawerHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let theme =
                MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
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
        cx.update(rv_ui_kit::theme::init);
        let (window, _) = rv_ui_kit::test_support::open_test_window(cx, None, |_, cx| {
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
                ModalFooter::new()
                    .child(
                        MonoButton::new("modal-first-btn", "Cancel")
                            .size(ControlSize::Large)
                            .build(&theme, cx)
                            .track_focus(&self.first_btn_focus),
                    )
                    .child(
                        MonoButton::new("modal-second-btn", "Confirm")
                            .variant(MonoButtonVariant::Primary)
                            .size(ControlSize::Large)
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
                        .size(ControlSize::Large)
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
                            ModalFooter::new().child(
                                MonoButton::new("stacked-ok", "Done")
                                    .variant(MonoButtonVariant::Primary)
                                    .size(ControlSize::Large)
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
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let close_count = Rc::new(Cell::new(0));
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
            let locale = if rtl { Locale::Ar } else { Locale::EnUs };
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                locale,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(800.), px(600.))),
            |_, cx| {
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
            },
        );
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
            use crate::{AnchoredPopover, ContextPopup};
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
                rv_ui_kit::theme::init(cx);
            }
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
        rv_ui_kit::test_support::open_test_window(cx, None, |_, cx| {
            cx.new(|_| OverlayHarness {
                modal: false,
                anchored: false,
                context: false,
                nested: false,
                theme: MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true),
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

    #[gpui_kit::test]
    fn modal_animated_exit_releases_overlay_stack_and_focus_synchronously(cx: &mut TestAppContext) {
        struct AnimatedModalHarness {
            open: bool,
            mode: ModalMode,
            bg_clicks: Rc<Cell<usize>>,
            outside_focus: FocusHandle,
            theme: MonoTheme,
        }
        impl Render for AnimatedModalHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let bg_clicks = Rc::clone(&self.bg_clicks);
                div()
                    .id("anim-modal-root")
                    .test_support()
                    .size_full()
                    .child(
                        MonoButton::new("anim-bg-btn", "Behind")
                            .build(&self.theme, cx)
                            .track_focus(&self.outside_focus)
                            .on_click(move |_, _, _| bg_clicks.set(bg_clicks.get() + 1)),
                    )
                    .child(
                        ModalDialog::new("anim-modal", self.theme)
                            .open(self.open)
                            .mode(self.mode)
                            .animated_exit(true)
                            .child("Exiting dialog"),
                    )
            }
        }

        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let bg_clicks = Rc::new(Cell::new(0));
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(false);
        });
        let (window, entity) =
            rv_ui_kit::test_support::open_test_window(cx, Some(size(px(480.), px(320.))), {
                let bg_clicks = Rc::clone(&bg_clicks);
                move |_, cx| {
                    cx.new(|cx| AnimatedModalHarness {
                        open: true,
                        mode: ModalMode::Modal,
                        bg_clicks,
                        outside_focus: cx.focus_handle(),
                        theme,
                    })
                }
            });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(rv_ui_kit::cdk::overlay::has_active_modal(window, cx));
        })
        .unwrap();

        // Advance past entrance duration so `Presence` reaches `Present` before closing.
        cx.executor()
            .advance_clock(rv_ui_kit::motion::dur_base() + std::time::Duration::from_millis(20));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();

        entity.update(cx, |h, cx| {
            h.open = false;
            cx.notify();
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            // Modal card still fades out, while modality + click blocking cleared synchronously!
            assert!(window.try_find("anim-modal").is_some());
            assert!(!rv_ui_kit::cdk::overlay::has_active_modal(window, cx));
            window.click("anim-bg-btn", cx);
            assert_eq!(bg_clicks.get(), 1);
        })
        .unwrap();

        cx.executor().advance_clock(
            rv_ui_kit::motion::dur_modal_exit() + std::time::Duration::from_millis(20),
        );
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("anim-modal").is_none());
        })
        .unwrap();

        // Modeless mode does not assert active modal lock or block background clicks.
        entity.update(cx, |h, cx| {
            h.mode = ModalMode::Modeless;
            h.open = true;
            cx.notify();
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();
        cx.executor()
            .advance_clock(rv_ui_kit::motion::dur_base() + std::time::Duration::from_millis(20));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("anim-modal").visible());
            assert!(!rv_ui_kit::cdk::overlay::has_active_modal(window, cx));
            window.click("anim-bg-btn", cx);
            assert_eq!(bg_clicks.get(), 2);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn modal_dialog_blocks_background_hover_scroll_and_right_click_on_alert_and_stacked_layers(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::ScrollDelta;
        use gpui_kit::point;

        struct PassThroughHarness {
            alert_open: bool,
            parent_open: bool,
            child_open: bool,
            child_close_on_backdrop: bool,
            bg_clicks: Rc<Cell<usize>>,
            bg_hovers: Rc<Cell<usize>>,
            bg_scrolls: Rc<Cell<usize>>,
            parent_clicks: Rc<Cell<usize>>,
            parent_hovers: Rc<Cell<usize>>,
            theme: MonoTheme,
        }

        impl Render for PassThroughHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = self.theme;
                let bg_clicks = Rc::clone(&self.bg_clicks);
                let bg_hovers = Rc::clone(&self.bg_hovers);
                let bg_scrolls = Rc::clone(&self.bg_scrolls);
                let parent_clicks = Rc::clone(&self.parent_clicks);
                let parent_hovers = Rc::clone(&self.parent_hovers);
                let view = cx.entity();
                let child_view = view.clone();

                div()
                    .id("modal-passthrough-root")
                    .test_support()
                    .size_full()
                    .relative()
                    .on_scroll(move |_, _, _| {
                        bg_scrolls.set(bg_scrolls.get() + 1);
                    })
                    .child(
                        div()
                            .id("modal-bg-hover-probe")
                            .absolute()
                            .top(px(24.))
                            .left(px(24.))
                            .on_hover(move |hovered, _, _| {
                                if *hovered {
                                    bg_hovers.set(bg_hovers.get() + 1);
                                }
                            })
                            .child(
                                MonoButton::new("modal-bg-btn", "Behind")
                                    .build(&theme, cx)
                                    .on_click(move |_, _, _| {
                                        bg_clicks.set(bg_clicks.get() + 1);
                                    }),
                            ),
                    )
                    .child(
                        ModalDialog::alert("pt-alert", theme)
                            .open(self.alert_open)
                            .width(px(220.))
                            .title("Alert"),
                    )
                    .child(
                        ModalDialog::new("pt-parent", theme)
                            .open(self.parent_open)
                            .width(px(300.))
                            .title("Parent")
                            .child(
                                div()
                                    .id("pt-parent-hover-probe")
                                    .on_hover(move |hovered, _, _| {
                                        if *hovered {
                                            parent_hovers.set(parent_hovers.get() + 1);
                                        }
                                    })
                                    .child(
                                        MonoButton::new("pt-parent-btn", "ParentAction")
                                            .build(&theme, cx)
                                            .on_click(move |_, _, _| {
                                                parent_clicks.set(parent_clicks.get() + 1);
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        ModalDialog::new("pt-child", theme)
                            .open(self.child_open)
                            .stacked(true)
                            .close_on_backdrop_press(self.child_close_on_backdrop)
                            .width(px(180.))
                            .title("Child")
                            .on_close(move |_, cx| {
                                child_view.update(cx, |this, cx| {
                                    this.child_open = false;
                                    cx.notify();
                                });
                            }),
                    )
            }
        }

        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let bg_clicks = Rc::new(Cell::new(0));
        let bg_hovers = Rc::new(Cell::new(0));
        let bg_scrolls = Rc::new(Cell::new(0));
        let parent_clicks = Rc::new(Cell::new(0));
        let parent_hovers = Rc::new(Cell::new(0));
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(true);
        });
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(560.), px(420.))),
            |_, cx| {
                cx.new(|_| PassThroughHarness {
                    alert_open: true,
                    parent_open: false,
                    child_open: false,
                    child_close_on_backdrop: false,
                    bg_clicks: Rc::clone(&bg_clicks),
                    bg_hovers: Rc::clone(&bg_hovers),
                    bg_scrolls: Rc::clone(&bg_scrolls),
                    parent_clicks: Rc::clone(&parent_clicks),
                    parent_hovers: Rc::clone(&parent_hovers),
                    theme,
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("pt-alert").visible());
            window.hover("modal-bg-btn", cx);
            window.click("modal-bg-btn", cx);
            window.right_click("modal-bg-btn", cx);
            window.scroll("modal-bg-btn", ScrollDelta::Lines(point(0.0, -3.0)), cx);
            window.render_frame(cx);
            assert_eq!(bg_hovers.get(), 0);
            assert_eq!(bg_clicks.get(), 0);
            assert_eq!(bg_scrolls.get(), 0);
            assert!(window.find("pt-alert").visible());
        })
        .unwrap();

        // Stacked layer 1 blocks both parent layer-0 modal and background.
        entity.update(cx, |this, cx| {
            this.alert_open = false;
            this.parent_open = true;
            this.child_open = true;
            this.child_close_on_backdrop = false;
            cx.notify();
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("pt-child").visible());
            window.hover("modal-bg-btn", cx);
            window.click("modal-bg-btn", cx);
            window.scroll("modal-bg-btn", ScrollDelta::Lines(point(0.0, -3.0)), cx);
            window.hover("pt-parent-btn", cx);
            window.click("pt-parent-btn", cx);
            window.right_click("pt-parent-btn", cx);
            window.render_frame(cx);
            assert_eq!(bg_hovers.get(), 0);
            assert_eq!(bg_clicks.get(), 0);
            assert_eq!(bg_scrolls.get(), 0);
            assert_eq!(parent_hovers.get(), 0);
            assert_eq!(parent_clicks.get(), 0);
            assert!(window.find("pt-child").visible());

            // Clicking backdrop with dismiss enabled closes ONLY child modal and swallows click.
            entity.update(cx, |this, cx| {
                this.child_close_on_backdrop = true;
                cx.notify();
            });
            window.render_frame(cx);
            let bg_pos = window.find("modal-bg-btn").bounds().center();
            window.click_at("modal-passthrough-root", bg_pos, cx);
            window.render_frame(cx);
            assert!(!entity.read(cx).child_open);
            assert!(entity.read(cx).parent_open);
            assert_eq!(bg_clicks.get(), 0);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn drawer_backdrop_blocks_underlying_hover_and_scroll(cx: &mut TestAppContext) {
        use gpui_kit::ScrollDelta;
        use gpui_kit::point;

        struct DrawerOcclusionHarness {
            open: bool,
            dismissals: Rc<Cell<usize>>,
            under_clicks: Rc<Cell<usize>>,
            under_hovers: Rc<Cell<usize>>,
            under_scrolls: Rc<Cell<usize>>,
            theme: MonoTheme,
        }

        impl Render for DrawerOcclusionHarness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let theme = self.theme;
                let dismissals = Rc::clone(&self.dismissals);
                let under_clicks = Rc::clone(&self.under_clicks);
                let under_hovers = Rc::clone(&self.under_hovers);
                let under_scrolls = Rc::clone(&self.under_scrolls);
                let view = cx.entity();

                div()
                    .id("drawer-occ-root")
                    .test_support()
                    .size_full()
                    .relative()
                    .on_scroll(move |_, _, _| {
                        under_scrolls.set(under_scrolls.get() + 1);
                    })
                    .child(
                        div()
                            .id("drawer-under-hover-probe")
                            .absolute()
                            .top(px(40.))
                            .left(px(40.))
                            .on_hover(move |hovered, _, _| {
                                if *hovered {
                                    under_hovers.set(under_hovers.get() + 1);
                                }
                            })
                            .child(
                                MonoButton::new("drawer-under-btn", "Under")
                                    .build(&theme, cx)
                                    .on_click(move |_, _, _| {
                                        under_clicks.set(under_clicks.get() + 1);
                                    }),
                            ),
                    )
                    .when(self.open, |this| {
                        this.child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .flex_row()
                                .child(drawer_scrim(&theme))
                                .child(drawer_backdrop(
                                    "occ-drawer-backdrop",
                                    &theme,
                                    move |_, cx| {
                                        dismissals.set(dismissals.get() + 1);
                                        view.update(cx, |h, cx| {
                                            h.open = false;
                                            cx.notify();
                                        });
                                    },
                                ))
                                .child(
                                    div()
                                        .id("occ-drawer-panel")
                                        .test_support()
                                        .w(px(220.))
                                        .h_full(),
                                ),
                        )
                    })
            }
        }

        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let dismissals = Rc::new(Cell::new(0));
        let under_clicks = Rc::new(Cell::new(0));
        let under_hovers = Rc::new(Cell::new(0));
        let under_scrolls = Rc::new(Cell::new(0));
        cx.update(rv_ui_kit::theme::init);
        let (window, _) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(520.), px(340.))),
            |_, cx| {
                cx.new(|_| DrawerOcclusionHarness {
                    open: true,
                    dismissals: Rc::clone(&dismissals),
                    under_clicks: Rc::clone(&under_clicks),
                    under_hovers: Rc::clone(&under_hovers),
                    under_scrolls: Rc::clone(&under_scrolls),
                    theme,
                })
            },
        );

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.hover("drawer-under-btn", cx);
            window.scroll("drawer-under-btn", ScrollDelta::Lines(point(0.0, -2.0)), cx);
            window.render_frame(cx);
            assert_eq!(under_hovers.get(), 0);
            assert_eq!(under_scrolls.get(), 0);

            window.click("occ-drawer-backdrop", cx);
            window.render_frame(cx);
            assert_eq!(dismissals.get(), 1);
            assert_eq!(under_clicks.get(), 0);
        })
        .unwrap();
    }
}
