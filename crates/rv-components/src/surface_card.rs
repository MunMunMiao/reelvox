//! [`SurfaceCard`]: the one filled, bordered, elevated surface primitive.
//!
//! Every application and plugin card, composer frame, code surface, floating pill and drag
//! ghost draws its fill, border, radius and dual-layer shadow here, so material polarity
//! (Light outer hairline vs Dark inset rim) and the composer focus transition come from one
//! place instead of per-call-site `.border_1()` + `BoxShadow` hand-rolling.

use gpui_kit::base::animation::Lerp as _;
use gpui_kit::base::{StyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnimationExt as _, AnyElement, App, Div, ElementId, FocusHandle, Hsla, InteractiveElement,
    Interactivity, IntoElement, ParentElement, Pixels, RenderOnce, Role, SharedString, Stateful,
    StatefulInteractiveElement, StyleRefinement, Styled, Window, div,
};
use rv_core::{EASE_SNAP, ElevationLevel};
use rv_ui_kit::elevation;
use rv_ui_kit::motion;
use rv_ui_kit::theme::{MonoTheme, metrics};

const DRAG_GHOST_BORDER_PX: Pixels = gpui_kit::px(1.5);

/// Material role of a [`SurfaceCard`]. Each variant owns one fill / border / radius / elevation
/// combination from the design-token ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfaceVariant {
    /// Default canvas card sitting directly on the window background (`theme.bg`).
    Stage,
    /// Inset well: metadata blocks, previews, and status summaries.
    Recessed,
    /// Subtle secondary surface above the canvas.
    Subtle,
    /// Raised card on the elevated surface (`theme.bg_elev`).
    Elevated,
    /// AI composer frame with a rest-to-focus shadow transition and keyboard focus halo.
    Composer,
    /// Fenced code surface with a clipped radius so the horizontal scrollbar stays inside.
    Code,
    /// Floating pill (jump-to-bottom, drag previews) at popover elevation.
    FloatingPill,
    /// Drag ghost shown while a tile or row is being dragged.
    DragGhost,
}

impl SurfaceVariant {
    fn fill(self, theme: &MonoTheme) -> Hsla {
        match self {
            Self::Stage => theme.bg,
            Self::Recessed => theme.bg_chrome,
            Self::Subtle => theme.surface_card_subtle,
            Self::Elevated | Self::Composer | Self::FloatingPill => theme.bg_elev,
            Self::DragGhost => theme.bg.opacity(0.92),
            Self::Code => theme.surface_code,
        }
    }

    fn border(self, theme: &MonoTheme, composer_t: f32) -> Hsla {
        match self {
            Self::Composer => composer_border_lerp(composer_t, theme),
            Self::Stage | Self::Recessed => theme.card_border,
            Self::Subtle | Self::Code | Self::FloatingPill => theme.border,
            Self::Elevated => theme.border_strong,
            Self::DragGhost => theme.accent,
        }
    }

    fn radius(self) -> Pixels {
        match self {
            Self::Recessed | Self::Subtle => metrics::RADIUS_CARD,
            Self::Stage | Self::Elevated | Self::Code | Self::DragGhost => metrics::RADIUS_LG,
            Self::Composer => metrics::RADIUS_XL,
            Self::FloatingPill => metrics::RADIUS_FULL,
        }
    }

    fn elevation(self) -> ElevationLevel {
        match self {
            Self::Recessed | Self::Subtle | Self::Code => ElevationLevel::Flat,
            Self::Stage | Self::Elevated => ElevationLevel::Card,
            Self::Composer => ElevationLevel::ComposerRest,
            Self::FloatingPill | Self::DragGhost => ElevationLevel::Popover,
        }
    }
}

/// Composer border interpolated smoothly between resting (`theme.border`) and focused (`theme.border_strong`).
fn composer_border_lerp(t: f32, theme: &MonoTheme) -> Hsla {
    theme.border.lerp(&theme.border_strong, t.clamp(0.0, 1.0))
}

/// Sample the composer rest-to-focus transition shared by render and the motion test.
fn composer_focus_progress(
    id: &ElementId,
    focused: bool,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    motion::sample_bool(id.clone(), focused, motion::transition_base(), window, cx)
}

fn default_id(variant: SurfaceVariant) -> ElementId {
    match variant {
        SurfaceVariant::Stage => "surface-card-stage",
        SurfaceVariant::Recessed => "surface-card-recessed",
        SurfaceVariant::Subtle => "surface-card-subtle",
        SurfaceVariant::Elevated => "surface-card-elevated",
        SurfaceVariant::Composer => "surface-card-composer",
        SurfaceVariant::Code => "surface-card-code",
        SurfaceVariant::FloatingPill => "surface-card-floating-pill",
        SurfaceVariant::DragGhost => "surface-card-drag-ghost",
    }
    .into()
}

/// A themed, elevated surface: the only place a card fill, rim and shadow are assembled.
#[derive(IntoElement)]
pub struct SurfaceCard {
    base: Stateful<Div>,
    id: ElementId,
    style: StyleRefinement,
    theme: MonoTheme,
    variant: SurfaceVariant,
    focus: Option<FocusHandle>,
    aria_label: Option<SharedString>,
    role: Option<Role>,
    border_override: Option<Hsla>,
    focused: bool,
    animated_enter: bool,
    enter_epoch: u64,
    observed: bool,
    children: Vec<AnyElement>,
}

impl_debug_non_exhaustive!(SurfaceCard, id, variant, focused);

impl SurfaceCard {
    /// A card in `variant` with a stable default id; pass [`Self::id`] to override it.
    pub fn new(variant: SurfaceVariant, theme: MonoTheme) -> Self {
        Self::with_id(variant, default_id(variant), theme, false)
    }

    /// Default canvas card.
    pub fn stage(theme: MonoTheme) -> Self {
        Self::new(SurfaceVariant::Stage, theme)
    }

    /// Inset well for metadata, previews and summaries.
    pub fn recessed(theme: MonoTheme) -> Self {
        Self::new(SurfaceVariant::Recessed, theme)
    }

    /// Subtle secondary surface.
    pub fn subtle(theme: MonoTheme) -> Self {
        Self::new(SurfaceVariant::Subtle, theme)
    }

    /// Raised card on `bg_elev`.
    pub fn elevated(theme: MonoTheme) -> Self {
        Self::new(SurfaceVariant::Elevated, theme)
    }

    /// AI composer frame; pair with [`Self::focused`] for the rest-to-focus shadow.
    pub fn composer(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self::with_id(SurfaceVariant::Composer, id.into(), theme, true)
    }

    /// Fenced code surface (clips its content to the radius).
    pub fn code(theme: MonoTheme) -> Self {
        Self::new(SurfaceVariant::Code, theme)
    }

    /// Floating pill at popover elevation; pair with [`Self::animated_enter`].
    pub fn floating_pill(id: impl Into<ElementId>, theme: MonoTheme) -> Self {
        Self::with_id(SurfaceVariant::FloatingPill, id.into(), theme, true)
    }

    /// Drag ghost shown while dragging a tile or row.
    pub fn drag_ghost(theme: MonoTheme) -> Self {
        Self::new(SurfaceVariant::DragGhost, theme)
    }

    fn with_id(variant: SurfaceVariant, id: ElementId, theme: MonoTheme, observed: bool) -> Self {
        Self {
            base: div().id(id.clone()),
            id,
            style: StyleRefinement::default(),
            theme,
            variant,
            focus: None,
            aria_label: None,
            role: None,
            border_override: None,
            focused: false,
            animated_enter: false,
            enter_epoch: 0,
            observed,
            children: Vec::new(),
        }
    }

    /// Overrides the default element id (call before interaction builders).
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self.base = div().id(self.id.clone());
        self.observed = true;
        self
    }

    builder_setters! {
        /// Attaches a focus handle; `.test_support()` is registered before `.track_focus()`.
        opt_ref_clone track_focus -> focus: FocusHandle;
        /// Accessible name for the card.
        opt_into aria_label: SharedString;
        /// AccessKit role for the card (defaults to the base element's role).
        opt role: Role;
        /// Replaces the variant border colour (selection, merge target, editing).
        opt border_override: Hsla;
        /// Composer only: animates the resting shadow to the focused shadow.
        focused: bool;
        /// Fades and lifts the card in once on mount (skipped under reduced motion).
        animated_enter: bool;
        /// Changes the enter-animation key so a remount restarts the fade.
        enter_epoch: u64;
    }
}

impl_styled!(SurfaceCard);
impl_parent_element!(SurfaceCard);

impl InteractiveElement for SurfaceCard {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl StatefulInteractiveElement for SurfaceCard {}

impl RenderOnce for SurfaceCard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            mut base,
            id,
            style,
            theme,
            variant,
            focus,
            aria_label,
            role,
            border_override,
            focused,
            animated_enter,
            enter_epoch,
            observed,
            children,
        } = self;

        let keyboard = window.last_input_was_keyboard();
        let composer_t = if variant == SurfaceVariant::Composer {
            composer_focus_progress(&id, focused, window, cx)
        } else {
            0.0
        };
        let mut shadows = if variant == SurfaceVariant::Composer {
            elevation::composer_shadows_lerp(composer_t, &theme)
        } else {
            elevation::elevation_shadows(variant.elevation(), &theme)
        };
        if variant == SurfaceVariant::Composer && focused && keyboard {
            shadows.extend(elevation::focus_ring_shadows(&theme, theme.bg_elev));
        }
        let border = border_override.unwrap_or_else(|| variant.border(&theme, composer_t));

        base = base
            .bg(variant.fill(&theme))
            .rounded(variant.radius())
            .when(variant == SurfaceVariant::DragGhost, |el| {
                el.border(DRAG_GHOST_BORDER_PX)
            })
            .when(variant != SurfaceVariant::DragGhost, |el| el.border_1())
            .border_color(border)
            .shadow(shadows);
        if variant == SurfaceVariant::Code {
            base = base.overflow_hidden();
        }
        if let Some(role) = role {
            base = base.role(role);
        }
        if let Some(aria_label) = aria_label {
            base = base.aria_label(aria_label);
        }
        let card = base.refine_style(&style).children(children);

        fn finish_enter<E: Styled + IntoElement + 'static>(
            el: E,
            id: ElementId,
            enter_epoch: u64,
            animate: bool,
        ) -> AnyElement {
            if animate {
                el.with_animation(
                    (id, SharedString::from(format!("enter-{enter_epoch}"))),
                    motion::enter_animation(motion::dur_snap(), EASE_SNAP),
                    |card, delta| {
                        card.opacity(delta)
                            .mt(metrics::MOTION_SLIDE_SM * (1.0 - delta))
                    },
                )
                .into_any_element()
            } else {
                el.into_any_element()
            }
        }
        let animate = animated_enter && motion::should_animate(cx);
        if observed || focus.is_some() {
            let card = card
                .test_support()
                .when_some(focus, |el, handle| el.track_focus(&handle));
            finish_enter(card, id, enter_epoch, animate)
        } else {
            finish_enter(card, id, enter_epoch, animate)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::base::TestTextExt as _;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, IsZero as _, Render, TestAppContext, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
    use rv_ui_kit::theme::apply_theme_to_gpui;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::time::Duration;

    struct Cards(MonoTheme);

    impl Render for Cards {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let theme = self.0;
            div()
                .size_full()
                .flex()
                .flex_col()
                .gap_2()
                .bg(theme.bg_canvas)
                .child(
                    SurfaceCard::stage(theme)
                        .id("card-stage")
                        .h(px(40.))
                        .child("stage"),
                )
                .child(SurfaceCard::recessed(theme).id("card-recessed").h(px(40.)))
                .child(SurfaceCard::subtle(theme).id("card-subtle").h(px(40.)))
                .child(SurfaceCard::elevated(theme).id("card-elevated").h(px(40.)))
                .child(SurfaceCard::code(theme).id("card-code").h(px(40.)))
                .child(SurfaceCard::floating_pill("card-pill", theme).h(px(40.)))
                .child(SurfaceCard::drag_ghost(theme).id("card-ghost").h(px(40.)))
                .child(
                    SurfaceCard::stage(theme)
                        .id("card-override")
                        .h(px(40.))
                        .border_override(theme.accent),
                )
                .child(
                    SurfaceCard::subtle(theme)
                        .id("card-named")
                        .role(Role::Group)
                        .aria_label("Summary")
                        .child(
                            div()
                                .id("card-named-text")
                                .test_support()
                                .test_text("Mood")
                                .child("Mood"),
                        )
                        .h(px(40.)),
                )
        }
    }

    fn open(cx: &mut TestAppContext, theme: MonoTheme) -> gpui_kit::WindowHandle<Cards> {
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            apply_theme_to_gpui(
                theme.color_theme,
                if theme.is_dark {
                    ThemePreference::Dark
                } else {
                    ThemePreference::Light
                },
                Locale::EnUs,
                theme.is_dark,
                UiFontSize::Default,
                cx,
            );
            cx.set_reduce_motion(true);
        });
        let window = cx.open_window(size(px(640.), px(560.)), |_, _| Cards(theme));
        cx.run_until_parked();
        window
    }

    #[gpui_kit::test]
    fn variants_paint_their_fill_and_border(cx: &mut TestAppContext) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        let window = open(cx, theme);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            for (id, variant) in [
                ("card-stage", SurfaceVariant::Stage),
                ("card-recessed", SurfaceVariant::Recessed),
                ("card-subtle", SurfaceVariant::Subtle),
                ("card-elevated", SurfaceVariant::Elevated),
                ("card-code", SurfaceVariant::Code),
                ("card-ghost", SurfaceVariant::DragGhost),
            ] {
                let fill = variant.fill(&theme);
                assert!(
                    window
                        .painted_quads()
                        .iter()
                        .any(|quad| quad.background.as_solid() == Some(fill)),
                    "variant {variant:?} paints its fill"
                );
                assert!(
                    !window.find(id).bounds().size.width.is_zero(),
                    "{id} renders"
                );
            }
            assert_eq!(window.find("card-named").role(), Some(Role::Group));
            assert_eq!(window.find("card-named").label(), Some("Summary"));
            assert!(texts(window).iter().any(|painted| painted.text() == "Mood"));
            assert!(
                window
                    .painted_quads()
                    .iter()
                    .any(|quad| quad.border_color == theme.accent),
                "border override paints the accent border"
            );
        })
        .unwrap();
    }

    struct ComposerProbe {
        focused: Rc<Cell<bool>>,
        theme: MonoTheme,
        samples: Rc<RefCell<Vec<(f32, Pixels)>>>,
    }

    impl Render for ComposerProbe {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let id: ElementId = "probe-composer".into();
            let t = composer_focus_progress(&id, self.focused.get(), window, cx);
            let offset = elevation::composer_shadows_lerp(t, &self.theme)
                .last()
                .map(|shadow| shadow.offset.y)
                .unwrap_or(px(0.));
            self.samples.borrow_mut().push((t, offset));
            div().size_full()
        }
    }

    fn refresh(window: &gpui_kit::WindowHandle<ComposerProbe>, cx: &mut TestAppContext) {
        window
            .update(cx, |_, window, _| window.refresh())
            .expect("composer probe window is open");
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn composer_focus_shadow_interpolates_and_reduce_motion_settles(cx: &mut TestAppContext) {
        let theme = MonoTheme::resolve(ColorThemeId::ArchivalStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            rv_ui_kit::theme::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::ArchivalStone,
                ThemePreference::Dark,
                Locale::EnUs,
                true,
                UiFontSize::Default,
                cx,
            );
        });
        let focused = Rc::new(Cell::new(false));
        let samples = Rc::new(RefCell::new(Vec::new()));
        let window = cx.open_window(size(px(320.), px(160.)), |_, _| ComposerProbe {
            focused: focused.clone(),
            theme,
            samples: samples.clone(),
        });
        cx.run_until_parked();
        let last = || {
            *samples
                .borrow()
                .last()
                .expect("probe sampled at least once")
        };
        assert_eq!(last().0, 0.0);

        focused.set(true);
        refresh(&window, cx);
        let start = last();
        assert_eq!(start.0, 0.0);

        cx.executor().advance_clock(Duration::from_millis(100));
        refresh(&window, cx);
        let mid = last();
        assert!(
            0.0 < mid.0 && mid.0 < 1.0,
            "expected interpolation, got {mid:?}"
        );
        assert!(mid.1 > start.1, "the contact shadow lifts while focusing");

        cx.executor().advance_clock(Duration::from_millis(100));
        refresh(&window, cx);
        assert_eq!(last().0, 1.0);

        cx.update(|cx| cx.set_reduce_motion(true));
        focused.set(false);
        refresh(&window, cx);
        assert_eq!(last().0, 0.0, "reduce motion settles instantly");
    }

    #[test]
    fn composer_border_lerps_smoothly_between_border_and_border_strong() {
        for dark in [false, true] {
            let theme = MonoTheme::resolve(
                ColorThemeId::ArchivalStone,
                if dark {
                    ThemePreference::Dark
                } else {
                    ThemePreference::Light
                },
                false,
            );
            assert_eq!(composer_border_lerp(0.0, &theme), theme.border);
            assert_eq!(composer_border_lerp(1.0, &theme), theme.border_strong);
            assert_eq!(composer_border_lerp(-0.5, &theme), theme.border);
            assert_eq!(composer_border_lerp(1.5, &theme), theme.border_strong);
            assert_eq!(
                composer_border_lerp(0.5, &theme),
                theme.border.lerp(&theme.border_strong, 0.5)
            );
        }
    }
}
