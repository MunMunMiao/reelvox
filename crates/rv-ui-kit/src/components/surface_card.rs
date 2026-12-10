//! [`SurfaceCard`]: the one filled, bordered, elevated surface primitive.
//!
//! Every application and plugin card, composer frame, code surface, floating pill and drag
//! ghost draws its fill, border, radius and dual-layer shadow here, so material polarity
//! (Light outer hairline vs Dark inset rim) and the composer focus transition come from one
//! place instead of per-call-site `.border_1()` + `BoxShadow` hand-rolling.

use crate::elevation;
use crate::motion;
use crate::theme::{MonoTheme, metrics};
use gpui_kit::base::{StyledExt as _, TestSupportExt as _};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnimationExt as _, AnyElement, App, Div, ElementId, FocusHandle, Hsla, InteractiveElement,
    Interactivity, IntoElement, ParentElement, Pixels, RenderOnce, Role, SharedString, Stateful,
    StatefulInteractiveElement, StyleRefinement, Styled, Window, div,
};
use rv_core::{EASE_SNAP, ElevationLevel};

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
            Self::Recessed => theme.surface_inset,
            Self::Subtle => theme.bg_subtle,
            Self::Elevated | Self::Composer | Self::FloatingPill | Self::DragGhost => theme.bg_elev,
            Self::Code => theme.surface_code,
        }
    }

    fn border(self, theme: &MonoTheme, focused: bool, keyboard: bool) -> Hsla {
        match self {
            Self::Composer => {
                if focused && keyboard {
                    theme.focus
                } else if focused {
                    theme.fg_3
                } else {
                    theme.input_border
                }
            }
            Self::Stage => theme.card_border,
            Self::Recessed | Self::Subtle | Self::Code | Self::FloatingPill => theme.border,
            Self::Elevated | Self::DragGhost => theme.border_strong,
        }
    }

    fn radius(self) -> Pixels {
        match self {
            Self::Stage | Self::Recessed | Self::Subtle => metrics::RADIUS_MD,
            Self::Elevated | Self::Code => metrics::RADIUS_LG,
            Self::Composer => metrics::RADIUS_XL,
            Self::FloatingPill => metrics::RADIUS_FULL,
            Self::DragGhost => metrics::RADIUS_SM,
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

impl std::fmt::Debug for SurfaceCard {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SurfaceCard")
            .field("id", &self.id)
            .field("variant", &self.variant)
            .field("focused", &self.focused)
            .finish_non_exhaustive()
    }
}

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

    /// Attaches a focus handle; `.test_support()` is registered before `.track_focus()`.
    pub fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }

    /// Accessible name for the card.
    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    /// AccessKit role for the card (defaults to the base element's role).
    pub fn role(mut self, role: Role) -> Self {
        self.role = Some(role);
        self
    }

    /// Replaces the variant border colour (selection, merge target, editing).
    pub fn border_override(mut self, border: Hsla) -> Self {
        self.border_override = Some(border);
        self
    }

    /// Composer only: animates the resting shadow to the focused shadow.
    pub fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    /// Fades and lifts the card in once on mount (skipped under reduced motion).
    pub fn animated_enter(mut self, animated: bool) -> Self {
        self.animated_enter = animated;
        self
    }

    /// Changes the enter-animation key so a remount restarts the fade.
    pub fn enter_epoch(mut self, epoch: u64) -> Self {
        self.enter_epoch = epoch;
        self
    }
}

impl Styled for SurfaceCard {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for SurfaceCard {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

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
        let border = border_override.unwrap_or_else(|| variant.border(&theme, focused, keyboard));

        base = base
            .bg(variant.fill(&theme))
            .rounded(variant.radius())
            .border_1()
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

        if observed || focus.is_some() {
            let card = card
                .test_support()
                .when_some(focus, |el, handle| el.track_focus(&handle));
            if animated_enter && motion::should_animate(cx) {
                card.with_animation(
                    (id, SharedString::from(format!("enter-{enter_epoch}"))),
                    motion::enter_animation(motion::dur_snap(), EASE_SNAP),
                    |card, delta| {
                        card.opacity(delta)
                            .mt(metrics::MOTION_SLIDE_SM * (1.0 - delta))
                    },
                )
                .into_any_element()
            } else {
                card.into_any_element()
            }
        } else if animated_enter && motion::should_animate(cx) {
            card.with_animation(
                (id, SharedString::from(format!("enter-{enter_epoch}"))),
                motion::enter_animation(motion::dur_snap(), EASE_SNAP),
                |card, delta| {
                    card.opacity(delta)
                        .mt(metrics::MOTION_SLIDE_SM * (1.0 - delta))
                },
            )
            .into_any_element()
        } else {
            card.into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::apply_theme_to_gpui;
    use gpui_kit::base::TestTextExt as _;
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{Context, IsZero as _, Render, TestAppContext, px, size};
    use rv_core::{ColorThemeId, Locale, ThemePreference, UiFontSize};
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
            gpui_kit::init(cx);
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
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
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
                .first()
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
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme_to_gpui(
                ColorThemeId::StudioStone,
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
}
