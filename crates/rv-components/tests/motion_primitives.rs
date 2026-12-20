#![forbid(unsafe_code)]
//! Virtual-clock integration coverage for the `rv-ui-kit` motion primitives.
//!
//! Every animated component is driven with real virtual-clock ticks (`reduce_motion = false`) so
//! the suite catches a spring that never starts, a delay that leaks, a reveal that pops, an
//! overlay that animates out on close, or a reduce-motion branch that no longer snaps.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::test::{TestSupportExt as _, TestWindowExt};
use gpui_kit::{
    AnyWindowHandle, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    Render, Styled, TestAppContext, Window, div, point, px, size,
};
use rv_components::{
    AnchoredPopover, CollapsibleCard, ContextPopup, Disclosure, ModalDialog, MonoMenu,
    MonoPopupMenu, MonoPopupMenuItem, MonoSegmentedTab, MonoSegmentedTabs, MonoSkeleton,
    MonoSwitch, RevealActions, SurfaceCard, ToastItem, ToastStack, ToastTone,
    ToastTransitionStatus, UnderlineTab, UnderlineTabs,
};
use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
use rv_ui_kit::motion::{dur_base, dur_fast, dur_micro, dur_snap};
use rv_ui_kit::theme::{MonoTheme, apply_theme_to_gpui};

fn theme() -> MonoTheme {
    MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true)
}

fn setup(cx: &mut TestAppContext, reduce_motion: bool, locale: Locale) {
    cx.update(|cx| {
        rv_components::init(cx);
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
}

fn switch_locale(cx: &mut TestAppContext, locale: Locale) {
    cx.update(|cx| {
        apply_theme_to_gpui(
            ColorThemeId::ArchivalStone,
            ThemePreference::Dark,
            locale,
            true,
            UiFontSize::Default,
            cx,
        );
    });
}

fn open<V: Render + 'static>(
    cx: &mut TestAppContext,
    width: f32,
    height: f32,
    build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
) -> (AnyWindowHandle, Entity<V>) {
    let built = std::rc::Rc::new(std::cell::RefCell::new(None));
    let built_for_window = std::rc::Rc::clone(&built);
    let handle: AnyWindowHandle = cx
        .open_window(size(px(width), px(height)), move |window, cx| {
            let view = cx.new(|cx| build(window, cx));
            *built_for_window.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        })
        .into();
    let view = built
        .borrow_mut()
        .take()
        .expect("motion test window ran its build closure");
    (handle, view)
}

fn render(cx: &mut TestAppContext, window: AnyWindowHandle) {
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .expect("render motion test window");
}

fn advance(cx: &mut TestAppContext, millis: u64) {
    cx.executor().advance_clock(Duration::from_millis(millis));
}

fn pending_frames(cx: &mut TestAppContext, window: AnyWindowHandle) -> usize {
    cx.update_window(window, |_, window, cx| window.simulate_next_frame(cx))
        .expect("pump next frame")
}

/// Drain callbacks queued by the previous frame, render again at the same clock, and assert the
/// component asked for no further frame: the settled state schedules nothing new.
fn assert_settled(cx: &mut TestAppContext, window: AnyWindowHandle, what: &str) {
    let _ = pending_frames(cx, window);
    render(cx, window);
    assert_eq!(
        pending_frames(cx, window),
        0,
        "{what} keeps requesting animation frames after it settled"
    );
}

fn set_open<V: Render + 'static>(
    cx: &mut TestAppContext,
    entity: &Entity<V>,
    update: impl FnOnce(&mut V),
) {
    entity.update(cx, |view, cx| {
        update(view);
        cx.notify();
    });
}

// ---------------------------------------------------------------------------------------------
// 1. MonoSwitch spring
// ---------------------------------------------------------------------------------------------

struct SwitchHarness {
    checked: Rc<Cell<bool>>,
    theme: MonoTheme,
}

impl Render for SwitchHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let checked = self.checked.get();
        let sink = Rc::clone(&self.checked);
        div().p(px(24.)).child(
            MonoSwitch::new("motion-switch", self.theme)
                .medium()
                .checked(checked)
                .label("Spring")
                .on_change(move |next, _, _| sink.set(*next)),
        )
    }
}

fn thumb_x(cx: &mut TestAppContext, window: AnyWindowHandle) -> f32 {
    let t = theme();
    let expected = gpui_kit::Rgba::from(if t.is_dark { t.fg } else { t.bg_elev });
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        let scale = window.scale_factor();
        let switch_bounds = window.find("motion-switch").bounds().scale(scale);
        let thumb = window
            .painted_quads()
            .into_iter()
            .find(|quad| {
                quad.bounds.origin.y >= switch_bounds.top() - px(1.).scale(scale)
                    && quad.bounds.bottom() <= switch_bounds.bottom() + px(1.).scale(scale)
                    && quad.bounds.size.width == quad.bounds.size.height
                    && quad.bounds.size.width >= px(10.).scale(scale)
                    && quad.bounds.size.width <= px(22.).scale(scale)
                    && quad.background.as_solid().is_some_and(|bg| {
                        let actual = gpui_kit::Rgba::from(bg);
                        (actual.r - expected.r).abs() < 0.02
                            && (actual.g - expected.g).abs() < 0.02
                            && (actual.b - expected.b).abs() < 0.02
                    })
            })
            .expect("painted switch thumb quad");
        thumb.bounds.origin.x.0
    })
    .expect("render switch window")
}

fn click_switch(cx: &mut TestAppContext, window: AnyWindowHandle) {
    cx.update_window(window, |_, window, cx| window.click("motion-switch", cx))
        .expect("click switch");
}

#[gpui_kit::test]
fn mono_switch_spring_interpolates_and_respects_reduce_motion(cx: &mut TestAppContext) {
    setup(cx, false, Locale::EnUs);
    let checked = Rc::new(Cell::new(false));
    let (window, _) = open(cx, 320., 160., {
        let checked = Rc::clone(&checked);
        move |_, _| SwitchHarness {
            checked,
            theme: theme(),
        }
    });

    let start = thumb_x(cx, window);
    click_switch(cx, window);
    assert_eq!(
        thumb_x(cx, window),
        start,
        "the thumb spring starts from the resting position"
    );

    advance(cx, 40);
    let at_40 = thumb_x(cx, window);
    assert!(
        at_40 > start,
        "the thumb advances after 40 ms, got {at_40} from {start}"
    );

    advance(cx, 40);
    let at_80 = thumb_x(cx, window);
    assert!(
        at_80 > at_40,
        "the thumb keeps travelling between 40 ms and 80 ms: {at_40} -> {at_80}"
    );

    advance(cx, 2_000);
    let end = thumb_x(cx, window);
    assert!(
        end > at_80,
        "the thumb settles at the checked end: {at_80} -> {end}"
    );

    // RTL mirrors the travel: `margin-inline-start` becomes the right margin.
    switch_locale(cx, Locale::Ar);
    click_switch(cx, window);
    advance(cx, 2_000);
    let rtl_start = thumb_x(cx, window);
    click_switch(cx, window);
    assert_eq!(
        thumb_x(cx, window),
        rtl_start,
        "the RTL thumb also starts from rest"
    );
    advance(cx, 80);
    let rtl_mid = thumb_x(cx, window);
    assert!(
        rtl_mid < rtl_start,
        "the RTL thumb travels toward the leading edge: {rtl_start} -> {rtl_mid}"
    );
    advance(cx, 2_000);
    let rtl_end = thumb_x(cx, window);
    assert!(
        rtl_end < rtl_mid,
        "the RTL thumb settles at the mirrored end: {rtl_mid} -> {rtl_end}"
    );

    // Reduced motion snaps the thumb instead of springing.
    cx.update(|cx| cx.set_reduce_motion(true));
    click_switch(cx, window);
    assert_eq!(
        thumb_x(cx, window),
        rtl_start,
        "reduced motion settles the thumb on the unchecked end in one frame"
    );
}

// ---------------------------------------------------------------------------------------------
// 2. Disclosure lazy content, presence reveal, rapid reversal
// ---------------------------------------------------------------------------------------------

struct DisclosureHarness {
    open: bool,
    calls: Rc<Cell<usize>>,
    theme: MonoTheme,
}

impl Render for DisclosureHarness {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let calls = Rc::clone(&self.calls);
        div().p(px(24.)).child(
            Disclosure::new("motion-disclosure", "motion-disclosure-toggle", self.theme)
                .open(self.open)
                .label("Details")
                .on_toggle(move |next, _, cx| {
                    view.update(cx, |harness, cx| {
                        harness.open = next;
                        cx.notify();
                    });
                })
                .content_fn(move |_, _| {
                    calls.set(calls.get() + 1);
                    div()
                        .id("motion-body")
                        .test_support()
                        .h(px(40.))
                        .child("Body")
                        .into_any_element()
                }),
        )
    }
}

fn reveal_height(cx: &mut TestAppContext, window: AnyWindowHandle) -> Option<f32> {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.try_find("motion-body").map(|_| {
            let card_h: f32 = window.find("motion-disclosure").bounds().size.height.into();
            let trigger_h: f32 = window
                .find("motion-disclosure-toggle")
                .bounds()
                .size
                .height
                .into();
            (card_h - trigger_h).max(0.0)
        })
    })
    .expect("render disclosure window")
}

#[gpui_kit::test]
fn disclosure_lazy_content_fn_presence_reveal_and_rapid_reversal(cx: &mut TestAppContext) {
    setup(cx, false, Locale::EnUs);
    let calls = Rc::new(Cell::new(0));
    let (window, entity) = open(cx, 360., 260., {
        let calls = Rc::clone(&calls);
        move |_, _| DisclosureHarness {
            open: false,
            calls,
            theme: theme(),
        }
    });

    assert_eq!(reveal_height(cx, window), None);
    assert_eq!(
        calls.get(),
        0,
        "a closed disclosure must not build its body"
    );

    set_open(cx, &entity, |harness| harness.open = true);
    reveal_height(cx, window);
    assert!(calls.get() > 0, "the lazy body builds while entering");

    advance(cx, 100);
    let middle = reveal_height(cx, window).expect("mid-flight reveal");
    assert!(
        0.0 < middle && middle < 40.0,
        "the reveal expands smoothly over dur_base, got {middle}"
    );

    advance(cx, dur_base().as_millis() as u64);
    let expanded = reveal_height(cx, window).expect("settled reveal");
    assert!(
        (expanded - 40.0).abs() < 0.5,
        "the reveal settles fully open, got {expanded}"
    );

    // Rapid open -> close -> open reversal must never pop or unmount mid-flight.
    set_open(cx, &entity, |harness| harness.open = false);
    assert!(
        reveal_height(cx, window).is_some(),
        "closing keeps the body mounted while it animates out"
    );
    advance(cx, 40);
    set_open(cx, &entity, |harness| harness.open = true);
    let reversed = reveal_height(cx, window).expect("reversed reveal stays mounted");
    assert!(
        (0.0..=40.5).contains(&reversed),
        "the reversal continues from the current height, got {reversed}"
    );
    advance(cx, 30);
    set_open(cx, &entity, |harness| harness.open = false);
    let reversing_out = reveal_height(cx, window).expect("second reversal stays mounted");
    assert!(
        (0.0..=40.5).contains(&reversing_out),
        "the second reversal does not pop, got {reversing_out}"
    );
    advance(cx, 30);
    set_open(cx, &entity, |harness| harness.open = true);
    advance(cx, dur_base().as_millis() as u64);
    let reopened = reveal_height(cx, window).expect("reopened reveal");
    assert!(
        (reopened - 40.0).abs() < 0.5,
        "the reversal settles fully open, got {reopened}"
    );

    // Exit uses dur_snap, then the subtree returns to Absent.
    set_open(cx, &entity, |harness| harness.open = false);
    assert!(reveal_height(cx, window).is_some());
    advance(cx, dur_snap().as_millis() as u64);
    assert_eq!(
        reveal_height(cx, window),
        None,
        "the reveal unmounts after its dur_snap exit"
    );
    let settled_calls = calls.get();
    assert_eq!(reveal_height(cx, window), None);
    assert_eq!(
        calls.get(),
        settled_calls,
        "an absent disclosure never rebuilds its body"
    );

    // RTL still expands.
    switch_locale(cx, Locale::Ar);
    set_open(cx, &entity, |harness| harness.open = true);
    advance(cx, dur_base().as_millis() as u64 + 200);
    let rtl_open = reveal_height(cx, window).expect("RTL reveal");
    assert!((rtl_open - 40.0).abs() < 0.5, "RTL expands, got {rtl_open}");

    // Reduced motion mounts and unmounts synchronously.
    cx.update(|cx| cx.set_reduce_motion(true));
    set_open(cx, &entity, |harness| harness.open = false);
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(
            window.try_find("motion-body").is_none(),
            "reduced motion unmounts the body on the closed frame"
        );
    })
    .expect("query reduced-motion disclosure");
    set_open(cx, &entity, |harness| harness.open = true);
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        let body = window.find("motion-body");
        assert!(body.visible(), "reduced motion mounts the body instantly");
        assert_eq!(body.bounds().size.height, px(40.));
    })
    .expect("query reduced-motion disclosure body");
}

// ---------------------------------------------------------------------------------------------
// 3. RevealActions cadence
// ---------------------------------------------------------------------------------------------

struct RevealHarness {
    hovered: Rc<Cell<bool>>,
    immediate: Rc<Cell<bool>>,
}

impl Render for RevealHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().p(px(24.)).child(
            RevealActions::new("motion-reveal-actions", self.hovered.get())
                .immediate(self.immediate.get())
                .child(div().id("motion-reveal-child").test_support().child("Copy")),
        )
    }
}

fn reveal_visible(cx: &mut TestAppContext, window: AnyWindowHandle) -> bool {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.find("motion-reveal-actions").visible()
    })
    .expect("render reveal window")
}

#[gpui_kit::test]
fn reveal_actions_enforces_100ms_hover_dwell_immediate_focus_and_60ms_hide(
    cx: &mut TestAppContext,
) {
    setup(cx, false, Locale::EnUs);
    let hovered = Rc::new(Cell::new(false));
    let immediate = Rc::new(Cell::new(false));
    let (window, _) = open(cx, 320., 160., {
        let hovered = Rc::clone(&hovered);
        let immediate = Rc::clone(&immediate);
        move |_, _| RevealHarness { hovered, immediate }
    });

    assert!(!reveal_visible(cx, window), "the action bar starts hidden");

    hovered.set(true);
    assert!(
        !reveal_visible(cx, window),
        "hover does not reveal instantly"
    );
    advance(cx, 50);
    assert!(
        !reveal_visible(cx, window),
        "the bar stays hidden inside the 100 ms dwell"
    );

    advance(cx, 51);
    assert!(
        reveal_visible(cx, window),
        "the bar fades in once the 100 ms dwell elapses"
    );
    assert!(
        pending_frames(cx, window) > 0,
        "the 120 ms snap fade is still animating"
    );

    advance(cx, dur_snap().as_millis() as u64 + 16);
    assert!(reveal_visible(cx, window), "the bar settles fully revealed");
    assert_settled(cx, window, "RevealActions fade-in");

    // `immediate` (keyboard focus / copied state) reveals without the dwell.
    immediate.set(true);
    assert!(
        reveal_visible(cx, window),
        "immediate reveals on the first frame"
    );
    immediate.set(false);
    hovered.set(false);
    assert!(
        reveal_visible(cx, window),
        "the bar stays visible at the start of its hide fade"
    );
    advance(cx, 30);
    assert!(
        reveal_visible(cx, window),
        "the bar is still mid-fade after 30 ms"
    );
    advance(cx, 31);
    assert!(
        !reveal_visible(cx, window),
        "the bar finishes its 60 ms fade"
    );

    // Reduced motion settles both directions instantly.
    cx.update(|cx| cx.set_reduce_motion(true));
    hovered.set(true);
    assert!(
        reveal_visible(cx, window),
        "reduced motion reveals instantly"
    );
    hovered.set(false);
    assert!(
        !reveal_visible(cx, window),
        "reduced motion hides instantly"
    );
}

// ---------------------------------------------------------------------------------------------
// 4. SurfaceCard::composer focus shadow
// ---------------------------------------------------------------------------------------------

struct ComposerHarness {
    focused: Rc<Cell<bool>>,
    theme: MonoTheme,
}

impl Render for ComposerHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().p(px(24.)).child(
            SurfaceCard::composer("motion-composer", self.theme)
                .focused(self.focused.get())
                .w(px(260.))
                .h(px(80.))
                .child(div().p(px(8.)).child("Compose")),
        )
    }
}

fn composer_visible(cx: &mut TestAppContext, window: AnyWindowHandle) -> bool {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.find("motion-composer").visible()
    })
    .expect("render composer window")
}

#[gpui_kit::test]
fn surface_card_composer_focus_shadow_interpolates_and_settles(cx: &mut TestAppContext) {
    setup(cx, false, Locale::EnUs);
    let focused = Rc::new(Cell::new(false));
    let (window, _) = open(cx, 360., 200., {
        let focused = Rc::clone(&focused);
        move |_, _| ComposerHarness {
            focused,
            theme: theme(),
        }
    });

    assert!(composer_visible(cx, window));
    assert_eq!(
        pending_frames(cx, window),
        0,
        "a resting composer schedules no frames"
    );

    focused.set(true);
    assert!(composer_visible(cx, window));
    assert!(
        pending_frames(cx, window) > 0,
        "focusing starts the dur_base shadow transition"
    );

    advance(cx, 100);
    assert!(composer_visible(cx, window));
    assert!(
        pending_frames(cx, window) > 0,
        "the shadow transition is still running at its midpoint"
    );

    advance(cx, 100 + 16);
    assert!(composer_visible(cx, window));
    assert_settled(cx, window, "SurfaceCard::composer focus shadow");

    // Reduced motion snaps to the focused elevation without scheduling frames.
    cx.update(|cx| cx.set_reduce_motion(true));
    focused.set(false);
    assert!(composer_visible(cx, window));
    assert_eq!(
        pending_frames(cx, window),
        0,
        "reduced motion settles the composer shadow instantly"
    );
}

// ---------------------------------------------------------------------------------------------
// 5. Overlay entrances and synchronous close
// ---------------------------------------------------------------------------------------------

struct OverlayHarness {
    modal: bool,
    nested_dimmed: bool,
    popover: bool,
    context: bool,
    theme: MonoTheme,
}

impl Render for OverlayHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let popover = AnchoredPopover::new("motion-popover", self.theme)
            .open(self.popover)
            .anchor_bounds(gpui_kit::Bounds::new(
                point(px(24.), px(24.)),
                size(px(90.), px(24.)),
            ))
            .child(div().id("motion-popover-body").child("Popover"));
        let context = ContextPopup::new("motion-context", point(px(24.), px(160.)), self.theme)
            .open(self.context)
            .child(div().id("motion-context-body").child("Context"));
        let modal = ModalDialog::new("motion-modal", self.theme)
            .open(self.modal)
            .nested_dimmed(self.nested_dimmed)
            .width(px(320.))
            .child("Modal body");
        div().size_full().child(popover).child(context).child(modal)
    }
}

fn overlay_present(cx: &mut TestAppContext, window: AnyWindowHandle, id: &str) -> bool {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id.to_owned()).is_some()
    })
    .expect("render overlay window")
}

#[gpui_kit::test]
fn overlay_entrances_animate_and_unmount_synchronously_on_close(cx: &mut TestAppContext) {
    setup(cx, false, Locale::EnUs);
    let (window, entity) = open(cx, 640., 480., move |_, _| OverlayHarness {
        modal: false,
        nested_dimmed: false,
        popover: false,
        context: false,
        theme: theme(),
    });

    // AnchoredPopover enters over dur_micro (160ms Crisp).
    set_open(cx, &entity, |harness| harness.popover = true);
    assert!(
        overlay_present(cx, window, "motion-popover"),
        "the popover mounts on the first frame"
    );
    assert!(
        pending_frames(cx, window) > 0,
        "the popover enter animation schedules frames"
    );
    advance(cx, dur_micro().as_millis() as u64 + 16);
    assert!(overlay_present(cx, window, "motion-popover"));
    assert_settled(cx, window, "AnchoredPopover entrance");
    set_open(cx, &entity, |harness| harness.popover = false);
    assert!(
        !overlay_present(cx, window, "motion-popover"),
        "closing the popover unmounts it synchronously"
    );

    // ContextPopup enters over dur_fast (60ms FadeOnly).
    set_open(cx, &entity, |harness| harness.context = true);
    assert!(overlay_present(cx, window, "motion-context"));
    assert!(
        pending_frames(cx, window) > 0,
        "the context popup enter animation schedules frames"
    );
    advance(cx, dur_fast().as_millis() as u64 + 16);
    assert!(overlay_present(cx, window, "motion-context"));
    assert_settled(cx, window, "ContextPopup entrance");
    set_open(cx, &entity, |harness| harness.context = false);
    assert!(
        !overlay_present(cx, window, "motion-context"),
        "closing the context popup unmounts it synchronously"
    );

    // ModalDialog enters over dur_base, including its nested-dimmed variant.
    for nested_dimmed in [false, true] {
        set_open(cx, &entity, |harness| {
            harness.modal = true;
            harness.nested_dimmed = nested_dimmed;
        });
        assert!(
            overlay_present(cx, window, "motion-modal"),
            "the modal mounts on the first frame"
        );
        assert!(
            pending_frames(cx, window) > 0,
            "the modal enter animation schedules frames (dimmed = {nested_dimmed})"
        );
        advance(cx, dur_base().as_millis() as u64 + 16);
        assert!(overlay_present(cx, window, "motion-modal"));
        assert_settled(cx, window, "ModalDialog entrance");
        set_open(cx, &entity, |harness| harness.modal = false);
        assert!(
            !overlay_present(cx, window, "motion-modal"),
            "closing the modal unmounts it synchronously"
        );
    }

    // Reduced motion mounts every overlay settled on frame 1 and closes synchronously.
    cx.update(|cx| cx.set_reduce_motion(true));
    reduced_overlay_check(
        cx,
        window,
        &entity,
        "motion-popover",
        |harness| {
            harness.popover = true;
        },
        |harness| harness.popover = false,
    );
    reduced_overlay_check(
        cx,
        window,
        &entity,
        "motion-context",
        |harness| {
            harness.context = true;
        },
        |harness| harness.context = false,
    );
    reduced_overlay_check(
        cx,
        window,
        &entity,
        "motion-modal",
        |harness| {
            harness.modal = true;
        },
        |harness| harness.modal = false,
    );
}

fn reduced_overlay_check(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    entity: &Entity<OverlayHarness>,
    id: &str,
    open: impl Fn(&mut OverlayHarness),
    close: impl Fn(&mut OverlayHarness),
) {
    set_open(cx, entity, open);
    assert!(
        overlay_present(cx, window, id),
        "{id} mounts immediately under reduced motion"
    );
    assert_eq!(
        pending_frames(cx, window),
        0,
        "{id} schedules no entrance frames under reduced motion"
    );
    set_open(cx, entity, close);
    assert!(
        !overlay_present(cx, window, id),
        "{id} closes synchronously under reduced motion"
    );
}

// ---------------------------------------------------------------------------------------------
// 6. ToastStack Sonner reflow, RTL anchor, ending fade
// ---------------------------------------------------------------------------------------------

struct ToastHarness {
    status: Rc<Cell<ToastTransitionStatus>>,
    theme: MonoTheme,
}

impl Render for ToastHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let status = self.status.get();
        let items = (1..=3)
            .map(|id| ToastItem {
                id,
                message: format!("Message {id}").into(),
                tone: ToastTone::Info,
                action: None,
                status,
            })
            .collect();
        div().relative().size_full().child(ToastStack::new(
            items,
            "Close".into(),
            self.theme,
            |_, _, _| {},
        ))
    }
}

fn toast_ready(cx: &mut TestAppContext, window: AnyWindowHandle) {
    // Two frames measure row heights, then the Sonner springs settle.
    render(cx, window);
    render(cx, window);
    advance(cx, dur_base().as_millis() as u64 * 5);
    render(cx, window);
}

#[gpui_kit::test]
fn toast_stack_sonner_reflow_rtl_and_ending_fade(cx: &mut TestAppContext) {
    setup(cx, false, Locale::EnUs);
    let status = Rc::new(Cell::new(ToastTransitionStatus::Present));
    let (window, _) = open(cx, 480., 320., {
        let status = Rc::clone(&status);
        move |_, _| ToastHarness {
            status,
            theme: theme(),
        }
    });
    toast_ready(cx, window);

    cx.update_window(window, |_, window, _| {
        let overlay = window.find("toast-overlay").bounds();
        let viewport = window.viewport_size();
        assert!(
            (overlay.right() - (viewport.width - px(16.))).abs() <= px(1.),
            "LTR toast stack anchors to the bottom-right edge: {overlay:?}"
        );
        let newest = window.find("toast-3").bounds();
        let older = window.find("toast-2").bounds();
        assert_eq!(
            newest.origin.y - older.origin.y,
            px(14.),
            "the collapsed Sonner deck peeks each older toast by collapsed_peek"
        );
    })
    .expect("query toast stack");

    // Hover expands the deck.
    cx.update_window(window, |_, window, cx| window.hover("toast-overlay", cx))
        .expect("hover toast stack");
    advance(cx, dur_base().as_millis() as u64 * 5);
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        let newest = window.find("toast-3").bounds();
        let older = window.find("toast-2").bounds();
        assert!(
            newest.origin.y - older.origin.y > px(20.),
            "hover expands the Sonner deck past the collapsed 14 px peek: {newest:?} / {older:?}"
        );
    })
    .expect("query expanded toast stack");

    // Ending toasts fade out over dur_snap and then become invisible.
    status.set(ToastTransitionStatus::Ending);
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(
            window.find("toast-3").visible(),
            "an ending toast stays mounted at the start of its fade"
        );
    })
    .expect("query ending toast");
    advance(cx, dur_snap().as_millis() as u64 / 2);
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(
            window.find("toast-3").visible(),
            "an ending toast is still fading at the midpoint"
        );
    })
    .expect("query fading toast");
    advance(cx, dur_snap().as_millis() as u64);
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(
            !window.find("toast-3").visible(),
            "an ending toast finishes its fade after dur_snap"
        );
    })
    .expect("query faded toast");

    // RTL anchors the stack to the bottom-left edge.
    status.set(ToastTransitionStatus::Present);
    switch_locale(cx, Locale::Ar);
    toast_ready(cx, window);
    cx.update_window(window, |_, window, _| {
        let overlay = window.find("toast-overlay").bounds();
        assert!(
            (overlay.left() - px(16.)).abs() <= px(1.),
            "RTL toast stack anchors to the bottom-left edge: {overlay:?}"
        );
    })
    .expect("query RTL toast stack");

    // Reduced motion settles the ending fade on the same frame.
    cx.update(|cx| cx.set_reduce_motion(true));
    status.set(ToastTransitionStatus::Present);
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(window.find("toast-3").visible());
    })
    .expect("query reduced-motion toast");
    status.set(ToastTransitionStatus::Ending);
    render(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(
            !window.find("toast-3").visible(),
            "reduced motion ends the toast on the same frame"
        );
    })
    .expect("query reduced-motion ending toast");
}

struct SlidingTabsHarness {
    active_seg: usize,
    active_under: usize,
    theme: MonoTheme,
}

impl Render for SlidingTabsHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .size_full()
            .p_4()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                MonoSegmentedTabs::new("motion-seg", theme)
                    .selected_index(self.active_seg)
                    .tabs([
                        MonoSegmentedTab::new("Direct"),
                        MonoSegmentedTab::new("System"),
                        MonoSegmentedTab::new("Custom"),
                    ]),
            )
            .child(
                UnderlineTabs::new("motion-under", theme)
                    .selected_index(self.active_under)
                    .tabs([
                        UnderlineTab::new("u-0", "Overview"),
                        UnderlineTab::new("u-1", "Permissions"),
                        UnderlineTab::new("u-2", "Diagnostics"),
                    ]),
            )
    }
}

#[gpui_kit::test]
fn sliding_indicator_tabs_stay_static_on_frame1_spring_on_switch_and_respect_reduce_motion(
    cx: &mut TestAppContext,
) {
    setup(cx, false, Locale::EnUs);
    let (window, entity) = open(cx, 520., 220., |_, _| SlidingTabsHarness {
        active_seg: 0,
        active_under: 0,
        theme: theme(),
    });
    // Initial mount settles without sliding in from x=0.
    render(cx, window);
    render(cx, window);
    assert_settled(cx, window, "SlidingIndicator initial mount");

    // Switching active index triggers spring indicator travel and settles within 400ms.
    set_open(cx, &entity, |h| {
        h.active_seg = 2;
        h.active_under = 1;
    });
    render(cx, window);
    assert!(
        pending_frames(cx, window) > 0,
        "tab change must schedule SlidingIndicator spring frames"
    );
    advance(cx, 450);
    assert_settled(cx, window, "SlidingIndicator spring travel");

    // Under reduce_motion, switching tabs schedules zero frames.
    cx.update(|cx| cx.set_reduce_motion(true));
    set_open(cx, &entity, |h| {
        h.active_seg = 1;
        h.active_under = 2;
    });
    render(cx, window);
    assert_settled(cx, window, "SlidingIndicator under reduce_motion");
}

struct CollapsibleMotionHarness {
    open: bool,
    theme: MonoTheme,
}

impl Render for CollapsibleMotionHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().p_4().child(
            CollapsibleCard::new(
                "motion-cc",
                "motion-cc-hdr",
                "Read-only tools",
                self.open,
                self.theme,
            )
            .row(
                div()
                    .id("motion-cc-row")
                    .test_support()
                    .h(px(32.))
                    .child("Inspect"),
            ),
        )
    }
}

#[gpui_kit::test]
fn collapsible_card_reveals_with_motion_and_snaps_under_reduce_motion(cx: &mut TestAppContext) {
    setup(cx, false, Locale::EnUs);
    let (window, entity) = open(cx, 420., 240., |_, _| CollapsibleMotionHarness {
        open: false,
        theme: theme(),
    });
    render(cx, window);
    assert_settled(cx, window, "CollapsibleCard initial closed");

    set_open(cx, &entity, |h| h.open = true);
    render(cx, window);
    assert!(
        pending_frames(cx, window) > 0,
        "expanding CollapsibleCard must animate height reveal and chevron rotation"
    );
    advance(cx, dur_base().as_millis() as u64 + 60);
    assert_settled(cx, window, "CollapsibleCard expanded");

    cx.update(|cx| cx.set_reduce_motion(true));
    set_open(cx, &entity, |h| h.open = false);
    render(cx, window);
    assert_settled(cx, window, "CollapsibleCard under reduce_motion");
}

struct SkeletonMotionHarness {
    active: bool,
    theme: MonoTheme,
}

impl Render for SkeletonMotionHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().p_4().child(
            MonoSkeleton::line("motion-skel")
                .theme(self.theme)
                .active(self.active)
                .width(px(240.)),
        )
    }
}

#[gpui_kit::test]
fn mono_skeleton_shimmers_when_enabled_and_schedules_zero_frames_under_reduce_motion(
    cx: &mut TestAppContext,
) {
    setup(cx, false, Locale::EnUs);
    let (window, entity) = open(cx, 320., 120., |_, _| SkeletonMotionHarness {
        active: true,
        theme: theme(),
    });
    render(cx, window);
    assert!(
        pending_frames(cx, window) > 0,
        "active MonoSkeleton schedules shimmer frames when motion is enabled"
    );

    cx.update(|cx| cx.set_reduce_motion(true));
    render(cx, window);
    assert_settled(cx, window, "MonoSkeleton under reduce_motion");

    cx.update(|cx| cx.set_reduce_motion(false));
    set_open(cx, &entity, |h| h.active = false);
    render(cx, window);
    assert_settled(cx, window, "MonoSkeleton when active = false");
}

struct InstantMenuHarness {
    menu: Option<Entity<MonoPopupMenu>>,
    theme: MonoTheme,
}

impl Render for InstantMenuHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let mut root = div().size_full();
        if let Some(menu) = self.menu.clone() {
            root = root.child(ContextPopup::popup_menu(
                "instant-ctx-menu",
                point(px(40.), px(40.)),
                menu,
                theme,
            ));
        }
        root
    }
}

#[gpui_kit::test]
fn context_popup_menu_opens_instantly_with_zero_animation_frames(cx: &mut TestAppContext) {
    setup(cx, false, Locale::EnUs);
    let (window, entity) = open(cx, 480., 320., |_, _| InstantMenuHarness {
        menu: None,
        theme: theme(),
    });
    render(cx, window);

    let t = theme();
    cx.update_window(window, |_, window, cx| {
        let popup = MonoMenu::new("instant-menu", t)
            .item(MonoPopupMenuItem::new("im-1", "Play Next", t))
            .item(MonoPopupMenuItem::new("im-2", "Inspect Tags", t))
            .build_entity(window, cx);
        entity.update(cx, |h, cx| {
            h.menu = Some(popup);
            cx.notify();
        });
    })
    .expect("open instant context menu");
    render(cx, window);
    assert!(overlay_present(cx, window, "instant-ctx-menu"));
    assert_settled(cx, window, "ContextPopup::popup_menu opens instantly (0ms)");
}
