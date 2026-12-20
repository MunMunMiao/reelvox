//! [`ChatComposerBar`]: Grok × ChatGPT unified AI composer capsule built on [`SurfaceCard::composer`].
//!
//! Layout contract:
//! - Optional top inner context / skill / attachment chip row ([`ChatContextChip`]) — omitted
//!   entirely when empty so idle 1-line height stays compact.
//! - Middle auto-growing editor slot (`1–7` lines, `LINE_HEIGHT_MD` to `7 × LINE_HEIGHT_MD`).
//! - Bottom toolbar (`10px` left/right/bottom padding):
//!   - Bottom-left `28×28px` (`COMPOSER_ATTACH_SIZE`) bordered `+` vector button slot (or custom dropdown trigger).
//!   - Bottom-right `justify_end` cluster: cascading model selector slot + `6px` (`SPACE_6`) gap +
//!     **one single `28×28px` (`COMPOSER_ACTION_SIZE`) circular (`rounded_full`) action button**
//!     switching in-place between [`ChatComposerActionState::Disabled`] (`ArrowUp` muted),
//!     [`ChatComposerActionState::ReadyToSend`] (`ArrowUp` vermilion/ink), and
//!     [`ChatComposerActionState::StreamingStop`] (`Square` stop — **never** rendering Send and
//!     Stop side-by-side).

use std::rc::Rc;

use gpui_kit::base::{
    ElementExt as _, LogicalStyledExt as _, MotionReveal, StyledExt as _, TestSupportExt as _,
    TestTextExt as _,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, ElementId, Entity, FocusHandle, FontWeight, Hsla, IntoElement,
    MouseButton, ParentElement, Pixels, Rems, RenderOnce, Role, SharedString, StyleRefinement,
    Styled, Transformation, Window, div, px, rems,
};

use super::badges::BadgeVariant;
use super::button::{MonoButton, MonoButtonVariant};
use super::control_size::ControlSize;
use super::input::{MonoTextarea, TextareaState};
use super::surface_card::SurfaceCard;
use rv_ui_kit::icon::{Icon, IconName, IconNameExt as _};
use rv_ui_kit::motion;
use rv_ui_kit::theme::{MonoTheme, metrics};

const CHIP_ICON_GAP: Rems = rems(5.0 / rv_core::REM_BASE_PX);
const CHIP_LABEL_MAX_W: Pixels = px(180.);
const MAX_COMPOSER_LINES: f32 = 7.0;
const ACTION_MORPH_MIN_SCALE: f32 = 0.65;

fn action_blend_weights(ready_t: f32, stop_t: f32) -> (f32, f32, f32) {
    let r = ready_t.clamp(0.0, 1.0);
    let s = stop_t.clamp(0.0, 1.0);
    let sum = r + s;
    if sum > 1.0 {
        (0.0, r / sum, s / sum)
    } else {
        (1.0 - sum, r, s)
    }
}

fn mix_three_hsla(c0: Hsla, w0: f32, c1: Hsla, w1: f32, c2: Hsla, w2: f32) -> Hsla {
    if w0 >= 1.0 - 1e-6 && w1 <= 1e-6 && w2 <= 1e-6 {
        return c0;
    }
    if w1 >= 1.0 - 1e-6 && w0 <= 1e-6 && w2 <= 1e-6 {
        return c1;
    }
    if w2 >= 1.0 - 1e-6 && w0 <= 1e-6 && w1 <= 1e-6 {
        return c2;
    }
    let a = gpui_kit::Rgba::from(c0);
    let b = gpui_kit::Rgba::from(c1);
    let c = gpui_kit::Rgba::from(c2);
    gpui_kit::Rgba {
        r: a.r * w0 + b.r * w1 + c.r * w2,
        g: a.g * w0 + b.g * w1 + c.g * w2,
        b: a.b * w0 + b.b * w1 + c.b * w2,
        a: a.a * w0 + b.a * w1 + c.a * w2,
    }
    .into()
}

type ActionHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Tri-state of [`ChatComposerBar`]'s single `28×28px` circular action button.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChatComposerActionState {
    /// Empty or unsendable input: muted disabled circle with `ArrowUp`.
    #[default]
    Disabled,
    /// Non-empty prompt ready to submit: active vermilion/ink circle with `ArrowUp`.
    ReadyToSend,
    /// Assistant response streaming: in-place circular stop button (`Square`), never side-by-side.
    StreamingStop,
}

/// Compact context / skill / track attachment chip inside [`ChatComposerBar`]'s top chip row.
#[derive(IntoElement)]
pub struct ChatContextChip {
    id: ElementId,
    label: SharedString,
    icon: Option<IconName>,
    variant: BadgeVariant,
    remove: Option<(ElementId, SharedString, ActionHandler)>,
    theme: MonoTheme,
}

impl_debug_non_exhaustive!(ChatContextChip, id, label);

impl ChatContextChip {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, theme: MonoTheme) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            variant: BadgeVariant::Neutral,
            remove: None,
            theme,
        }
    }

    builder_setters! {
        opt icon: IconName;
        variant: BadgeVariant;
    }

    pub fn on_remove(
        mut self,
        close_id: impl Into<ElementId>,
        close_label: impl Into<SharedString>,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.remove = Some((close_id.into(), close_label.into(), Rc::new(handler)));
        self
    }
}

impl RenderOnce for ChatContextChip {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let (fg, bg, border) = match self.variant {
            BadgeVariant::Ok => (theme.ok, theme.ok_bg, theme.ok.opacity(0.24)),
            BadgeVariant::Warn => (theme.warn, theme.warn_bg, theme.warn.opacity(0.24)),
            BadgeVariant::Err => (theme.err, theme.err_bg, theme.err.opacity(0.24)),
            BadgeVariant::Cue => (theme.cue, theme.cue_bg, theme.cue.opacity(0.24)),
            BadgeVariant::Neutral => (theme.fg_2, theme.bg_subtle, theme.border),
        };
        let has_remove = self.remove.is_some();

        div()
            .id(self.id)
            .test_support()
            .aria_label(self.label.clone())
            .h(metrics::CONTROL_H_SM)
            .ps(metrics::SPACE_8, cx)
            .pe(
                if has_remove {
                    metrics::SPACE_4
                } else {
                    metrics::SPACE_8
                },
                cx,
            )
            .rounded(metrics::RADIUS_SM)
            .bg(bg)
            .border_1()
            .border_color(border)
            .text_size(metrics::FONT_SIZE_XS)
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .flex_shrink_0()
            .flex_row_dir(cx)
            .items_center()
            .gap(CHIP_ICON_GAP)
            .when_some(self.icon, |el, icon| {
                el.child(Icon::new(icon).xsmall().text_color(fg))
            })
            .child(
                div()
                    .max_w(CHIP_LABEL_MAX_W)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(self.label.clone().test_text(self.label)),
            )
            .when_some(self.remove, |el, (close_id, close_label, on_remove)| {
                el.child(
                    MonoButton::icon_only(close_id, IconName::X, close_label)
                        .variant(MonoButtonVariant::Subtle)
                        .size(ControlSize::Compact)
                        .build_base(&theme)
                        .w(metrics::ICON_SIZE_MD)
                        .h(metrics::ICON_SIZE_MD)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |ev, window, cx| on_remove(ev, window, cx)),
                )
            })
    }
}

/// Unified Grok × ChatGPT composer capsule built on [`SurfaceCard::composer`].
#[derive(IntoElement)]
pub struct ChatComposerBar {
    id: ElementId,
    theme: MonoTheme,
    focused: bool,
    aria_label: Option<SharedString>,
    chips: Vec<AnyElement>,
    editor: Option<AnyElement>,
    textarea: Option<Entity<TextareaState>>,
    attach_slot: Option<AnyElement>,
    attach_button_cfg: Option<(ElementId, SharedString, bool, Option<ActionHandler>)>,
    model_selector: Option<AnyElement>,
    action_id: ElementId,
    action_state: ChatComposerActionState,
    action_focus: Option<FocusHandle>,
    send_label: SharedString,
    stop_label: SharedString,
    on_send: Option<ActionHandler>,
    on_stop: Option<ActionHandler>,
    style: StyleRefinement,
}

impl_debug_non_exhaustive!(ChatComposerBar, id, focused, action_state);

impl ChatComposerBar {
    pub fn new(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        let id = id.into();
        let action_id = ElementId::Name(SharedString::from(format!("{id:?}-action")));
        Self {
            id,
            theme,
            focused: false,
            aria_label: None,
            chips: Vec::new(),
            editor: None,
            textarea: None,
            attach_slot: None,
            attach_button_cfg: None,
            model_selector: None,
            action_id,
            action_state: ChatComposerActionState::Disabled,
            action_focus: None,
            send_label: SharedString::from("Send message"),
            stop_label: SharedString::from("Stop generating"),
            on_send: None,
            on_stop: None,
            style: StyleRefinement::default(),
        }
    }

    builder_setters! {
        focused: bool;
        opt_into aria_label: SharedString;
        /// Custom auto-growing editor element (`1–7` lines).
        opt_el editor;
        /// Custom bottom-left `28×28` `+` trigger element (e.g. wrapped in a dropdown menu).
        opt_el attach_slot;
        /// Bottom-right cascading model selector trigger element.
        opt_el model_selector;
        into action_id: ElementId;
        action_state: ChatComposerActionState;
        opt_ref_clone action_focus -> action_focus: FocusHandle;
        into send_label: SharedString;
        into stop_label: SharedString;
        opt_rc on_send: (&ClickEvent, &mut Window, &mut App);
        opt_rc on_stop: (&ClickEvent, &mut Window, &mut App);
    }

    /// Binds a [`TextareaState`] directly into the `1–7` line auto-growing editor slot.
    pub fn textarea(mut self, state: &Entity<TextareaState>) -> Self {
        self.textarea = Some(state.clone());
        self
    }

    /// Appends one chip to the top inner context/skill/attachment chip row.
    pub fn chip(mut self, chip: impl IntoElement) -> Self {
        self.chips.push(chip.into_any_element());
        self
    }

    /// Appends multiple chips to the top inner context/skill/attachment chip row.
    pub fn chips(mut self, chips: impl IntoIterator<Item = impl IntoElement>) -> Self {
        self.chips
            .extend(chips.into_iter().map(IntoElement::into_any_element));
        self
    }

    /// Configures a built-in `28×28px` (`COMPOSER_ATTACH_SIZE`) bordered bottom-left `+` vector button.
    pub fn on_attach(
        mut self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        disabled: bool,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.attach_button_cfg = Some((id.into(), label.into(), disabled, Some(Rc::new(handler))));
        self
    }
}

impl_styled!(ChatComposerBar);

impl RenderOnce for ChatComposerBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let min_editor_h = metrics::LINE_HEIGHT_MD;
        let max_editor_h = metrics::LINE_HEIGHT_MD * MAX_COMPOSER_LINES;
        let has_bound_textarea = self.textarea.is_some();

        let editor_el = if let Some(custom) = self.editor {
            custom
        } else if let Some(state) = &self.textarea {
            MonoTextarea::unframed(state, &theme, cx)
        } else {
            div().h(min_editor_h).into_any_element()
        };

        let left_attach = if let Some(slot) = self.attach_slot {
            Some(slot)
        } else {
            self.attach_button_cfg
                .map(|(att_id, att_label, att_disabled, handler)| {
                    MonoButton::icon_only(att_id, IconName::Plus, att_label)
                        .variant(MonoButtonVariant::Secondary)
                        .size(ControlSize::Default)
                        .build(&theme, cx)
                        .disabled(att_disabled)
                        .w(metrics::COMPOSER_ATTACH_SIZE)
                        .h(metrics::COMPOSER_ATTACH_SIZE)
                        .rounded(metrics::RADIUS_MD)
                        .when_some(handler, |btn, cb| {
                            btn.on_click(move |ev, window, cx| cb(ev, window, cx))
                        })
                        .into_any_element()
                })
        };

        let is_disabled = self.action_state == ChatComposerActionState::Disabled;
        let is_ready = self.action_state == ChatComposerActionState::ReadyToSend;
        let is_stop = self.action_state == ChatComposerActionState::StreamingStop;
        let (ready_t, stop_t) = if motion::should_animate(cx) {
            (
                motion::sample_bool(
                    (self.id.clone(), "action-ready"),
                    is_ready,
                    motion::transition_fast(),
                    window,
                    cx,
                ),
                motion::sample_bool(
                    (self.id.clone(), "action-stop"),
                    is_stop,
                    motion::transition_fast(),
                    window,
                    cx,
                ),
            )
        } else {
            (f32::from(is_ready), f32::from(is_stop))
        };
        let (d_w, r_w, s_w) = action_blend_weights(ready_t, stop_t);
        let bg_color = mix_three_hsla(
            theme.send_disabled_bg,
            d_w,
            theme.accent_fill,
            r_w,
            theme.fg,
            s_w,
        );
        let fg_color = mix_three_hsla(
            theme.send_disabled_fg,
            d_w,
            theme.accent_fill_fg,
            r_w,
            theme.bg,
            s_w,
        );
        let hover_bg = mix_three_hsla(
            theme.send_disabled_bg,
            d_w,
            theme.accent_fill_hover,
            r_w,
            theme.fg_2,
            s_w,
        );
        let active_bg = mix_three_hsla(
            theme.send_disabled_bg,
            d_w,
            theme.accent_fill_active,
            r_w,
            theme.fg_2,
            s_w,
        );

        let action_label = if is_stop {
            self.stop_label
        } else {
            self.send_label
        };
        let action_icon = if stop_t <= 0.0 {
            Icon::new(IconName::ArrowUp)
                .with_size(metrics::ICON_SIZE_SM)
                .text_color(fg_color)
                .into_any_element()
        } else if stop_t >= 1.0 {
            Icon::new(IconName::STOP)
                .with_size(metrics::ICON_SIZE_XS)
                .text_color(fg_color)
                .into_any_element()
        } else {
            let arrow_scale = 1.0 - (1.0 - ACTION_MORPH_MIN_SCALE) * stop_t;
            let stop_scale = ACTION_MORPH_MIN_SCALE + (1.0 - ACTION_MORPH_MIN_SCALE) * stop_t;
            div()
                .relative()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::ArrowUp)
                                .with_size(metrics::ICON_SIZE_SM)
                                .text_color(fg_color)
                                .transform(
                                    Transformation::scale(gpui_kit::size(arrow_scale, arrow_scale))
                                        .with_alpha(1.0 - stop_t),
                                ),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::STOP)
                                .with_size(metrics::ICON_SIZE_XS)
                                .text_color(fg_color)
                                .transform(
                                    Transformation::scale(gpui_kit::size(stop_scale, stop_scale))
                                        .with_alpha(stop_t),
                                ),
                        ),
                )
                .into_any_element()
        };

        let mut action_btn = MonoButton::bare(self.action_id)
            .variant(MonoButtonVariant::Accent)
            .focus_ring()
            .a11y_label(action_label)
            .build_base(&theme)
            .w(metrics::COMPOSER_ACTION_SIZE)
            .h(metrics::COMPOSER_ACTION_SIZE)
            .rounded_full()
            .bg(bg_color)
            .text_color(fg_color)
            .styles(move |styles| {
                styles.disabled(move |d| d.bg(bg_color).text_color(fg_color).cursor_default())
            })
            .disabled(is_disabled)
            .child(action_icon);
        if !is_disabled {
            let on_click = if is_stop { self.on_stop } else { self.on_send };
            action_btn = action_btn
                .hover(move |s| s.bg(hover_bg))
                .active(move |s| s.bg(active_bg))
                .when_some(on_click, |b, cb| {
                    b.on_click(move |ev, window, cx| cb(ev, window, cx))
                });
        }
        if let Some(focus) = &self.action_focus {
            action_btn = action_btn.track_focus(focus);
        }
        let action_button = action_btn.into_any_element();

        let has_chips = !self.chips.is_empty();
        let chip_height_state =
            window.use_keyed_state((self.id.clone(), "chip-row-h"), cx, |_, _| px(0.));
        let chip_presence = motion::sample_presence(
            (self.id.clone(), "chip-row-presence"),
            has_chips,
            motion::transition_snap(),
            motion::transition_exit(),
            window,
            cx,
        );
        let chip_row_el = if has_chips {
            let chip_height_setter = chip_height_state.clone();
            let row = div()
                .id("composer-chip-row")
                .test_support()
                .px(metrics::SPACE_12)
                .pt(metrics::SPACE_10)
                .flex_row_dir(cx)
                .flex_wrap()
                .items_center()
                .gap(metrics::SPACE_6)
                .on_prepaint(move |bounds, _, cx| {
                    chip_height_setter.update(cx, |h, _| *h = bounds.size.height);
                })
                .children(self.chips);
            if motion::should_animate(cx) {
                Some(
                    div()
                        .w_full()
                        .opacity(chip_presence.progress)
                        .child(MotionReveal::new(
                            (self.id.clone(), "chip-row-reveal"),
                            chip_presence.progress,
                            row.into_any_element(),
                        ))
                        .into_any_element(),
                )
            } else {
                Some(row.into_any_element())
            }
        } else {
            let prev_h = *chip_height_state.read(cx);
            if motion::should_animate(cx) && chip_presence.should_render() && prev_h > px(0.) {
                Some(
                    MotionReveal::new(
                        (self.id.clone(), "chip-row-reveal"),
                        chip_presence.progress,
                        div().w_full().h(prev_h).into_any_element(),
                    )
                    .into_any_element(),
                )
            } else {
                None
            }
        };

        let editor_content = if has_bound_textarea {
            editor_el
        } else {
            div()
                .id((self.id.clone(), "editor-scroll"))
                .w_full()
                .min_h(min_editor_h)
                .max_h(max_editor_h)
                .overflow_y_scroll()
                .child(editor_el)
                .into_any_element()
        };

        SurfaceCard::composer(self.id, theme)
            .role(Role::Group)
            .focused(self.focused)
            .when_some(self.aria_label, |card, label| card.aria_label(label))
            .w_full()
            .flex()
            .flex_col()
            .when_some(chip_row_el, |card, chip_row| card.child(chip_row))
            .child(
                div()
                    .id("composer-editor-slot")
                    .test_support()
                    .w_full()
                    .min_h(min_editor_h)
                    .px(metrics::SPACE_12)
                    .pt(if has_chips {
                        metrics::SPACE_8
                    } else {
                        metrics::SPACE_10
                    })
                    .pb(metrics::SPACE_6)
                    .child(editor_content),
            )
            .child(
                div()
                    .id("composer-bottom-bar")
                    .test_support()
                    .w_full()
                    .px(metrics::SPACE_10)
                    .pb(metrics::SPACE_10)
                    .flex_row_dir(cx)
                    .items_center()
                    .justify_between()
                    .gap(metrics::SPACE_8)
                    .child(
                        div()
                            .flex_row_dir(cx)
                            .items_center()
                            .gap(metrics::SPACE_6)
                            .when_some(left_attach, |el, att| el.child(att)),
                    )
                    .child(
                        div()
                            .flex_row_dir(cx)
                            .items_center()
                            .justify_end()
                            .gap(metrics::SPACE_6)
                            .when_some(self.model_selector, |el, sel| el.child(sel))
                            .child(action_button),
                    ),
            )
            .refine_style(&self.style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Context, Render, TestAppContext, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::Cell;

    struct ComposerHarness {
        state: ChatComposerActionState,
        show_chip: bool,
        textarea: Entity<TextareaState>,
        sent: Rc<Cell<usize>>,
        stopped: Rc<Cell<usize>>,
        attached: Rc<Cell<usize>>,
        theme: MonoTheme,
    }

    impl Render for ComposerHarness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let sent = Rc::clone(&self.sent);
            let stopped = Rc::clone(&self.stopped);
            let attached = Rc::clone(&self.attached);
            let mut bar = ChatComposerBar::new("chat-composer", self.theme)
                .aria_label("Message composer")
                .textarea(&self.textarea)
                .action_id("composer-primary-action")
                .action_state(self.state)
                .on_attach("composer-attach", "Add context", false, move |_, _, _| {
                    attached.set(attached.get() + 1);
                })
                .model_selector(
                    MonoButton::new("composer-model", "Claude Sonnet")
                        .variant(MonoButtonVariant::Ghost)
                        .size(ControlSize::Compact)
                        .build(&self.theme, cx)
                        .dropdown_caret(true),
                )
                .on_send(move |_, _, _| sent.set(sent.get() + 1))
                .on_stop(move |_, _, _| stopped.set(stopped.get() + 1));

            if self.show_chip {
                bar = bar.chip(
                    ChatContextChip::new("chip-skill", "/tag-cleanup", self.theme)
                        .icon(IconName::Sparkles),
                );
            }

            div().size_full().p_4().child(bar)
        }
    }

    #[gpui_kit::test]
    fn composer_switches_single_28px_circular_action_in_place_across_all_three_states(
        cx: &mut TestAppContext,
    ) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let sent = Rc::new(Cell::new(0));
        let stopped = Rc::new(Cell::new(0));
        let attached = Rc::new(Cell::new(0));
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
        let (sent_ref, stopped_ref, attached_ref) =
            (Rc::clone(&sent), Rc::clone(&stopped), Rc::clone(&attached));
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(520.), px(260.))),
            |window, cx| {
                let textarea =
                    cx.new(|cx| TextareaState::new(window, cx).placeholder("Ask Reelvox…"));
                cx.new(|_| ComposerHarness {
                    state: ChatComposerActionState::Disabled,
                    show_chip: false,
                    textarea,
                    sent: sent_ref,
                    stopped: stopped_ref,
                    attached: attached_ref,
                    theme,
                })
            },
        );

        let disabled_bounds = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                assert!(
                    window.try_find("composer-chip-row").is_none(),
                    "empty chip list must render zero top chip row"
                );
                assert_eq!(
                    window.find("composer-attach").bounds().size,
                    size(px(28.), px(28.))
                );
                let act = window.find("composer-primary-action");
                assert_eq!(act.bounds().size, size(px(28.), px(28.)));
                assert_eq!(act.disabled(), Some(true));
                act.bounds()
            })
            .expect("measure disabled state");

        // Switch to ReadyToSend: exact same 28x28 slot activates on_send.
        cx.update(|cx| {
            entity.update(cx, |h, cx| {
                h.state = ChatComposerActionState::ReadyToSend;
                cx.notify();
            });
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let act = window.find("composer-primary-action");
            assert_eq!(act.bounds(), disabled_bounds);
            assert_ne!(act.disabled(), Some(true));
            window.click("composer-primary-action", cx);
            assert_eq!(sent.get(), 1);
            assert_eq!(stopped.get(), 0);
        })
        .expect("verify ReadyToSend");

        // Switch to StreamingStop: exact same 28x28 slot switches in-place to Stop (never side-by-side!).
        cx.update(|cx| {
            entity.update(cx, |h, cx| {
                h.state = ChatComposerActionState::StreamingStop;
                cx.notify();
            });
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let act = window.find("composer-primary-action");
            assert_eq!(act.bounds(), disabled_bounds);
            assert_eq!(act.label(), Some("Stop generating"));
            window.click("composer-primary-action", cx);
            assert_eq!(stopped.get(), 1);
            assert_eq!(sent.get(), 1);
        })
        .expect("verify StreamingStop");

        // Enable top chip row: mounts cleanly above editor slot.
        cx.update(|cx| {
            entity.update(cx, |h, cx| {
                h.show_chip = true;
                cx.notify();
            });
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("chip-skill").visible());
            assert_eq!(window.find("chip-skill").bounds().size.height, px(24.));
            window.click("composer-attach", cx);
            assert_eq!(attached.get(), 1);
        })
        .expect("verify chip row and attach button");
    }

    #[gpui_kit::test]
    fn composer_morphs_action_fill_over_60ms_reveals_chips_and_auto_grows(cx: &mut TestAppContext) {
        use std::time::Duration;

        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let sent = Rc::new(Cell::new(0));
        let stopped = Rc::new(Cell::new(0));
        let attached = Rc::new(Cell::new(0));
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            cx.set_reduce_motion(false);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let (sent_ref, stopped_ref, attached_ref) =
            (Rc::clone(&sent), Rc::clone(&stopped), Rc::clone(&attached));
        let (window, entity) = rv_ui_kit::test_support::open_test_window(
            cx,
            Some(size(px(520.), px(340.))),
            |window, cx| {
                let textarea = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(1, 7)
                        .placeholder("Ask Reelvox…")
                });
                cx.new(|_| ComposerHarness {
                    state: ChatComposerActionState::Disabled,
                    show_chip: false,
                    textarea,
                    sent: sent_ref,
                    stopped: stopped_ref,
                    attached: attached_ref,
                    theme,
                })
            },
        );

        let initial_editor_h = cx
            .update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let act = window.find("composer-primary-action");
                let act_bounds = act.bounds();
                let bg = window
                    .painted_quads()
                    .into_iter()
                    .find(|q| q.bounds == act_bounds.scale(window.scale_factor()))
                    .and_then(|q| q.background.as_solid())
                    .expect("painted disabled circle");
                assert_eq!(bg, theme.send_disabled_bg);
                window.find("composer-editor-slot").bounds().size.height
            })
            .expect("initial composer frame");

        // Transition Disabled -> ReadyToSend over 60ms.
        cx.update(|cx| {
            entity.update(cx, |h, cx| {
                h.state = ChatComposerActionState::ReadyToSend;
                cx.notify();
            });
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_millis(30));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let act_bounds = window.find("composer-primary-action").bounds();
            let mid_bg = window
                .painted_quads()
                .into_iter()
                .find(|q| q.bounds == act_bounds.scale(window.scale_factor()))
                .and_then(|q| q.background.as_solid())
                .expect("mid-lerp action circle");
            assert_ne!(mid_bg, theme.send_disabled_bg);
            assert_ne!(mid_bg, theme.accent_fill);
        })
        .unwrap();

        cx.executor().advance_clock(Duration::from_millis(40));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let act_bounds = window.find("composer-primary-action").bounds();
            let ready_bg = window
                .painted_quads()
                .into_iter()
                .find(|q| q.bounds == act_bounds.scale(window.scale_factor()))
                .and_then(|q| q.background.as_solid())
                .expect("settled ReadyToSend circle");
            assert_eq!(ready_bg, theme.accent_fill);
        })
        .unwrap();

        // Transition ReadyToSend -> StreamingStop keeps exact action slot & cross-morphs icons.
        cx.update_window(window, |_, window, cx| {
            entity.update(cx, |h, cx| {
                h.state = ChatComposerActionState::StreamingStop;
                h.show_chip = true;
                let ta = h.textarea.clone();
                ta.update(cx, |t, cx| {
                    t.set_value("line 1\nline 2\nline 3\nline 4", window, cx);
                });
                cx.notify();
            });
            window.render_frame(cx);
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let grown_editor_h = window.find("composer-editor-slot").bounds().size.height;
            assert!(
                grown_editor_h > initial_editor_h,
                "TextareaState::auto_grow should expand editor slot ({initial_editor_h:?} -> {grown_editor_h:?})"
            );
            assert!(window.find("chip-skill").visible());
        })
        .unwrap();
    }
}
