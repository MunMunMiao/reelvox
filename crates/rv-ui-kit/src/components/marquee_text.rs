//! Single-line marquee label with a smooth ping-pong scroll and dynamic edge fades.
//!
//! The label dwells flush at each end, slides across the overflow, then slides back.
//! Edge fades appear only on the side where content continues, so a flush edge never
//! dims. Everything is inert while paused, while the text fits, or under reduced motion:
//! in those states the component schedules no animation frames at all.

use crate::motion;
use crate::theme::metrics;
use gpui_kit::base::{TestSupportExt, TestTextExt};
use gpui_kit::prelude::*;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, App, ContentMask, ElementId, Entity, FontWeight, Hsla,
    IntoElement, Pixels, Rems, RenderOnce, ShapedLine, SharedString, TextAlign, TextRun, Window,
    canvas, div, fill, linear_color_stop, linear_gradient, point, px,
};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::Duration;

/// How long the line rests flush at each end before reversing.
const DWELL_SECS: f32 = 1.5;
/// Constant travel speed; long titles never scroll faster than this.
const SCROLL_SPEED_PX_PER_SEC: f32 = 32.0;
/// Short overflows still take a readable minimum to cross.
const MIN_TRAVEL_SECS: f32 = 1.2;
/// Distance over which an edge fade ramps from invisible to fully opaque.
const FADE_RAMP_PX: f32 = 8.0;
/// Width of each edge fade strip.
const EDGE_FADE_W: Rems = metrics::SPACE_12;
/// Overflows at or below this never scroll.
const OVERFLOW_EPSILON_PX: f32 = 1.0;
/// An edge within this distance of the line's limit is flush and paints no fade.
const FLUSH_EPSILON_PX: f32 = 0.5;
/// Overflows are bucketed to this granularity so sub-pixel resize jitter keeps one animation.
const OVERFLOW_QUANTUM_PX: f32 = 4.0;
/// Measured container widths within this distance are treated as unchanged.
const WIDTH_EPSILON_PX: f32 = 0.5;
/// Fades below this alpha are skipped entirely.
const FADE_EPSILON_ALPHA: f32 = 0.001;
/// Share of the travel distance each end glides through while easing in or out.
const EASE_EDGE_FRACTION: f32 = 0.12;

/// One sampled frame of the ping-pong cycle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarqueeFrame {
    /// How far the line is shifted from its flush position, in logical pixels.
    pub offset_px: f32,
    /// Opacity of the fade at the edge the line starts from.
    pub start_fade_alpha: f32,
    /// Opacity of the fade at the far edge.
    pub end_fade_alpha: f32,
}

/// Seconds for one full ping-pong cycle: a dwell at each end and a crossing of the overflow.
pub fn marquee_cycle_secs(overflow_px: f32) -> f32 {
    2.0 * (DWELL_SECS + travel_secs(overflow_px))
}

/// Sampling `elapsed_secs` into the cycle; always flush during the dwells.
pub fn marquee_phase_state(elapsed_secs: f32, overflow_px: f32) -> MarqueeFrame {
    let overflow = overflow_px.max(0.0);
    if overflow <= 0.0 {
        return MarqueeFrame {
            offset_px: 0.0,
            start_fade_alpha: 0.0,
            end_fade_alpha: 0.0,
        };
    }

    let travel = travel_secs(overflow);
    let cycle = 2.0 * (DWELL_SECS + travel);
    let t = elapsed_secs.max(0.0).rem_euclid(cycle);
    let offset_px = if t < DWELL_SECS {
        0.0
    } else if t < DWELL_SECS + travel {
        overflow * eased_travel_progress((t - DWELL_SECS) / travel)
    } else if t < 2.0 * DWELL_SECS + travel {
        overflow
    } else {
        overflow * (1.0 - eased_travel_progress((t - (2.0 * DWELL_SECS + travel)) / travel))
    };

    MarqueeFrame {
        offset_px,
        start_fade_alpha: fade_alpha(offset_px),
        end_fade_alpha: fade_alpha(overflow - offset_px),
    }
}

fn travel_secs(overflow_px: f32) -> f32 {
    (overflow_px.max(0.0) / SCROLL_SPEED_PX_PER_SEC).max(MIN_TRAVEL_SECS)
}

/// Maps linear travel progress `u` in `[0, 1]` onto an eased curve: quadratic glide over
/// the first and last [`EASE_EDGE_FRACTION`], constant speed through the middle.
///
/// The line accelerates out of a dwell and decelerates into the next one, so it never
/// changes velocity instantaneously at `DWELL_SECS` or at the end of a pass. Position and
/// velocity match exactly at both `EASE_EDGE_FRACTION` and `1 - EASE_EDGE_FRACTION`, and
/// the middle segment covers the remaining `1 - 2 * edge_rise` at `1 / mid_span` speed.
fn eased_travel_progress(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    let e = EASE_EDGE_FRACTION;
    let mid_span = 1.0 - e;
    let edge_rise = e / (2.0 * mid_span);
    if u < e {
        (u * u) / (2.0 * e * mid_span)
    } else if u > 1.0 - e {
        let remaining = 1.0 - u;
        1.0 - (remaining * remaining) / (2.0 * e * mid_span)
    } else {
        edge_rise + (u - e) / mid_span
    }
}

/// `0.0` while an edge is flush, ramping to fully opaque over [`FADE_RAMP_PX`].
fn fade_alpha(distance_px: f32) -> f32 {
    if distance_px <= FLUSH_EPSILON_PX {
        0.0
    } else {
        ((distance_px - FLUSH_EPSILON_PX) / FADE_RAMP_PX).clamp(0.0, 1.0)
    }
}

/// Animation identity: changing the text or the overflow bucket restarts at phase 0.
pub(crate) fn marquee_animation_key(
    id: &ElementId,
    text: &str,
    quantized_overflow_px: i32,
) -> ElementId {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    ElementId::from((
        id.clone(),
        format!("marquee-{}-{quantized_overflow_px}", hasher.finish()),
    ))
}

/// A single-line label that ping-pongs when it overflows its container.
#[derive(Debug, IntoElement)]
pub struct MarqueeText {
    id: ElementId,
    text: SharedString,
    font_size: Rems,
    color: Hsla,
    fade_bg: Hsla,
    active: bool,
    font_weight: FontWeight,
    centered: bool,
    rtl: bool,
}

impl MarqueeText {
    pub fn new(
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        font_size: Rems,
        color: Hsla,
        fade_bg: Hsla,
    ) -> Self {
        Self {
            id: id.into(),
            text: sanitize(text.into()),
            font_size,
            color,
            fade_bg,
            active: true,
            font_weight: FontWeight::NORMAL,
            centered: false,
            rtl: false,
        }
    }

    /// Pause the scroll while keeping the measured layout. Defaults to `true`.
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn font_weight(mut self, weight: FontWeight) -> Self {
        self.font_weight = weight;
        self
    }

    /// Center the text while it fits.
    pub fn centered(mut self, centered: bool) -> Self {
        self.centered = centered;
        self
    }

    /// Scroll right-to-left, mirroring the fade edges.
    pub fn rtl(mut self, rtl: bool) -> Self {
        self.rtl = rtl;
        self
    }

    fn static_line(&self, line_height: Pixels) -> impl IntoElement + Styled {
        div()
            .w_full()
            .min_w_0()
            .h(line_height)
            .line_height(line_height)
            .whitespace_nowrap()
            .truncate()
            .text_size(self.font_size)
            .text_color(self.color)
            .font_weight(self.font_weight)
            .when(self.centered, |line| line.text_center())
            .when(!self.centered && self.rtl, |line| line.text_right())
            .child(self.text.clone())
    }

    fn scrolling_line(
        &self,
        overflow_px: f32,
        shaped: ShapedLine,
        line_height: Pixels,
    ) -> impl IntoElement {
        let cycle_secs = marquee_cycle_secs(overflow_px);
        let key = marquee_animation_key(
            &self.id,
            &self.text,
            (overflow_px / OVERFLOW_QUANTUM_PX).round() as i32,
        );
        let fade_bg = self.fade_bg;
        let rtl = self.rtl;
        // The shaped line's natural box keeps the row's height identical to the
        // static label, so switching between the two never shifts the layout.

        let row = div()
            .relative()
            .w_full()
            .flex()
            .items_center()
            .when(rtl, |row| row.justify_end());

        row.with_animation(
            key,
            Animation::new(Duration::from_secs_f32(cycle_secs)).repeat(),
            move |row, phase| {
                let frame = marquee_phase_state(phase * cycle_secs, overflow_px);
                let (left_alpha, right_alpha) = if rtl {
                    (frame.end_fade_alpha, frame.start_fade_alpha)
                } else {
                    (frame.start_fade_alpha, frame.end_fade_alpha)
                };

                let shaped = shaped.clone();
                // Painting the shaped line directly, clipped to the container, keeps
                // its recorded bounds equal to the visible box: a mounted text child
                // would report the full unclipped string width to `texts(window)`.
                let text_line = canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            let x = if rtl {
                                bounds.right() - shaped.width() + px(frame.offset_px)
                            } else {
                                bounds.left() - px(frame.offset_px)
                            };
                            let y = bounds.top()
                                + ((bounds.size.height - line_height) * 0.5).max(px(0.));
                            let _ = shaped.paint(
                                point(x, y),
                                line_height,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        });
                    },
                )
                .w_full()
                .h(line_height);

                row.child(text_line)
                    .child(edge_fade(fade_bg, left_alpha, true))
                    .child(edge_fade(fade_bg, right_alpha, false))
            },
        )
    }
}

impl RenderOnce for MarqueeText {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let measured_width = window.use_keyed_state((self.id.clone(), "width"), cx, |_, _| 0.0_f32);
        let container_width = *measured_width.read(cx);

        let mut font = window.text_style().font();
        font.weight = self.font_weight;
        let run = TextRun {
            len: self.text.len(),
            font,
            color: self.color,
            ..Default::default()
        };
        let font_size = self.font_size.to_pixels(window.rem_size());
        let shaped = window
            .text_system()
            .shape_line(self.text.clone(), font_size, &[run], None);
        let text_width = shaped.width().as_f32();

        let overflow_px = (text_width - container_width).max(0.0);
        // Never animate before the container width is known: a 0px measurement would
        // briefly start a scroll and leave a stray frame request behind.
        let should_scroll = container_width > 0.0
            && self.active
            && overflow_px > OVERFLOW_EPSILON_PX
            && motion::should_animate(cx);

        let measure = measuring_canvas(measured_width.clone());
        let line_height = shaped.ascent + shaped.descent;
        let content: AnyElement = if should_scroll {
            self.scrolling_line(overflow_px, shaped, line_height)
                .into_any_element()
        } else {
            self.static_line(line_height).into_any_element()
        };

        div()
            .test_text(self.text.clone())
            .id(self.id.clone())
            .test_support()
            .relative()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .child(measure)
            .child(content)
    }
}

/// Records the container's real width for the next frame, notifying only on change.
///
/// The write is deferred out of prepaint: notifying the owning view mid-paint would
/// re-enter its update while the element tree still holds it.
fn measuring_canvas(width: Entity<f32>) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            let measured = bounds.size.width.as_f32();
            if (measured - *width.read(cx)).abs() <= WIDTH_EPSILON_PX {
                return;
            }
            let width = width.clone();
            window.defer(cx, move |_, cx| {
                width.update(cx, |stored, cx| {
                    if (measured - *stored).abs() > WIDTH_EPSILON_PX {
                        *stored = measured;
                        cx.notify();
                    }
                });
            });
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
}

/// A zero-hitbox gradient strip fading `fade_bg` into the container background.
fn edge_fade(fade_bg: Hsla, alpha: f32, left: bool) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            if alpha > FADE_EPSILON_ALPHA {
                window.paint_quad(fill(
                    bounds,
                    linear_gradient(
                        if left { 90.0 } else { 270.0 },
                        linear_color_stop(fade_bg.opacity(alpha), 0.0),
                        linear_color_stop(fade_bg.opacity(0.0), 1.0),
                    ),
                ));
            }
        },
    )
    .absolute()
    .top_0()
    .bottom_0()
    .w(EDGE_FADE_W)
    .when(left, |fade| fade.left_0())
    .when(!left, |fade| fade.right_0())
}

fn sanitize(text: SharedString) -> SharedString {
    if text.contains('\n') || text.contains('\r') {
        text.chars()
            .map(|ch| if ch == '\n' || ch == '\r' { ' ' } else { ch })
            .collect::<String>()
            .into()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{MonoTheme, metrics};
    use gpui_kit::base::test_support::texts;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AnyWindowHandle, Context, ElementId, Render, SharedString, Styled, TestAppContext,
        TextAlign, Window, div, px, size,
    };
    use rv_core::{ColorThemeId, ThemePreference};

    const LONG_TEXT: &str =
        "Now playing a remarkably long track title that overflows every narrow container";
    const OTHER_TEXT: &str =
        "A completely different long title that still overflows the narrow container";
    const NARROW: Pixels = px(120.);
    const WIDE: Pixels = px(240.);

    struct MarqueeHarness {
        text: SharedString,
        active: bool,
        rtl: bool,
        width: Pixels,
    }

    impl MarqueeHarness {
        fn new(text: &str, active: bool, rtl: bool, width: Pixels) -> Self {
            Self {
                text: text.to_owned().into(),
                active,
                rtl,
                width,
            }
        }
    }

    impl Render for MarqueeHarness {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
            div().w(self.width).overflow_hidden().child(
                MarqueeText::new(
                    "test-marquee",
                    self.text.clone(),
                    metrics::FONT_SIZE_SM,
                    theme.fg,
                    theme.bg,
                )
                .active(self.active)
                .rtl(self.rtl),
            )
        }
    }

    /// Renders through `update_window` (no root-view lease) so drawing can re-render it.
    fn settle(cx: &mut TestAppContext, window: AnyWindowHandle) {
        for _ in 0..3 {
            cx.update_window(window, |_, window, cx| window.render_frame(cx))
                .unwrap();
            cx.run_until_parked();
        }
    }

    /// Renders a clean frame and returns how many animation frames it asked for.
    ///
    /// The first render drains callbacks left over from the previous state (a frame
    /// already in flight when the view changed), so only the new state is measured.
    fn pending_frames(cx: &mut TestAppContext, window: AnyWindowHandle) -> usize {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let _stale = window.simulate_next_frame(cx);
            window.render_frame(cx);
            window.simulate_next_frame(cx)
        })
        .unwrap()
    }

    fn update_view<V: Render + 'static>(
        cx: &mut TestAppContext,
        window: AnyWindowHandle,
        change: impl FnOnce(&mut V, &mut Context<V>),
    ) {
        cx.update_window(window, |root, _, cx| {
            let view = root.downcast::<V>().expect("window root is the harness");
            view.update(cx, |view, cx| change(view, cx));
        })
        .unwrap();
    }

    #[test]
    fn marquee_phase_math_dwells_at_ends_and_hides_flush_edge_fades() {
        let overflow = 160.0_f32;
        assert!(
            (marquee_cycle_secs(overflow) - 13.0).abs() < 1e-4,
            "160px at 32px/s over two 1.5s dwells is a 13s cycle"
        );

        let state = |t: f32| marquee_phase_state(t, overflow);

        for t in [0.0, 1.4] {
            let frame = state(t);
            assert_eq!(frame.offset_px, 0.0, "start dwell keeps offset 0 (t={t})");
            assert_eq!(
                frame.start_fade_alpha, 0.0,
                "flush start edge paints no fade"
            );
            assert_eq!(
                frame.end_fade_alpha, 1.0,
                "far edge fades while content continues"
            );
        }

        let forward = state(4.0);
        assert!(forward.offset_px > 0.0 && forward.offset_px < overflow);
        assert_eq!(forward.start_fade_alpha, 1.0);
        assert_eq!(forward.end_fade_alpha, 1.0);

        for t in [6.5, 7.9] {
            let frame = state(t);
            assert!(
                (frame.offset_px - overflow).abs() < 0.01,
                "end dwell sits flush at {overflow} (t={t})"
            );
            assert_eq!(frame.start_fade_alpha, 1.0);
            assert_eq!(frame.end_fade_alpha, 0.0, "flush end edge paints no fade");
        }

        let back = state(10.5);
        assert!(back.offset_px > 0.0 && back.offset_px < overflow);
        assert_eq!(back.start_fade_alpha, 1.0);
        assert_eq!(back.end_fade_alpha, 1.0);

        // Eased ends: the opening 10% of travel covers far less ground than a 10%
        // slice across the constant-speed middle, so the line glides out of the dwell
        // instead of stepping to full speed.
        let travel = travel_secs(overflow);
        let early = state(DWELL_SECS + 0.1 * travel).offset_px;
        let mid_lo = state(DWELL_SECS + 0.45 * travel).offset_px;
        let mid_hi = state(DWELL_SECS + 0.55 * travel).offset_px;
        assert!(
            early < mid_hi - mid_lo,
            "eased start moves {early}px, less than the {}px mid-travel slice",
            mid_hi - mid_lo
        );
        assert!(
            (forward.offset_px - overflow / 2.0).abs() < 1e-4,
            "the eased curve is symmetric: u = 0.5 lands at half the overflow"
        );
        assert!(
            (back.offset_px - overflow / 2.0).abs() < 1e-4,
            "the return pass eases symmetrically too"
        );
    }

    /// The eased curve must be monotonic and C¹ so the line never snaps backward or
    /// jumps at a segment boundary.
    #[test]
    fn eased_travel_progress_is_monotonic_and_continuous() {
        let f = eased_travel_progress;
        assert_eq!(f(0.0), 0.0, "travel starts at the flush position");
        assert_eq!(f(0.5), 0.5, "halfway through travel is half the overflow");
        assert_eq!(f(1.0), 1.0, "travel ends flush at the far edge");

        let mut prev = f(0.0);
        for i in 1..=1000 {
            let u = i as f32 / 1000.0;
            let next = f(u);
            assert!(
                next >= prev,
                "eased travel must not regress at u={u}: {prev} -> {next}"
            );
            assert!(
                next - prev < 0.003,
                "eased travel must stay continuous at u={u}: {prev} -> {next}"
            );
            prev = next;
        }

        assert!(
            f(0.10) < f(0.55) - f(0.45),
            "ends ease, the middle crosses at constant full speed"
        );
    }

    #[test]
    fn marquee_static_line_right_aligns_rtl_and_centers_when_requested() {
        let theme = MonoTheme::resolve(ColorThemeId::StudioStone, ThemePreference::Dark, true);
        let align_of = |centered: bool, rtl: bool| {
            let marquee = MarqueeText::new(
                "static-align",
                "Short",
                metrics::FONT_SIZE_SM,
                theme.fg,
                theme.bg,
            )
            .centered(centered)
            .rtl(rtl);
            let mut line = marquee.static_line(px(16.));
            line.style().text.text_align
        };

        assert_eq!(
            align_of(false, false),
            None,
            "LTR keeps the inherited start alignment"
        );
        assert_eq!(
            align_of(false, true),
            Some(TextAlign::Right),
            "a paused or static RTL label stays flush to the right edge"
        );
        assert_eq!(align_of(true, false), Some(TextAlign::Center));
        assert_eq!(
            align_of(true, true),
            Some(TextAlign::Center),
            "centering wins over the RTL right alignment"
        );
    }

    #[gpui_kit::test]
    fn marquee_text_schedules_zero_frames_when_fitting_paused_or_reduced_motion(
        cx: &mut TestAppContext,
    ) {
        let fitting = cx.open_window(size(px(400.), px(60.)), |_, _| {
            MarqueeHarness::new("Short", true, false, WIDE)
        });
        let fitting: AnyWindowHandle = fitting.into();
        settle(cx, fitting);
        assert_eq!(
            pending_frames(cx, fitting),
            0,
            "fitting text never wakes the frame loop"
        );

        let paused = cx.open_window(size(px(400.), px(60.)), |_, _| {
            MarqueeHarness::new(LONG_TEXT, false, false, NARROW)
        });
        let paused: AnyWindowHandle = paused.into();
        settle(cx, paused);
        assert_eq!(
            pending_frames(cx, paused),
            0,
            "a paused marquee never wakes the frame loop"
        );

        update_view::<MarqueeHarness>(cx, paused, |view, cx| {
            view.active = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(pending_frames(cx, paused) > 0, "an active marquee animates");

        update_view::<MarqueeHarness>(cx, paused, |view, cx| {
            view.active = false;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(
            pending_frames(cx, paused),
            0,
            "pausing mid-scroll stops the frame loop"
        );

        cx.update(|cx| cx.set_reduce_motion(true));
        update_view::<MarqueeHarness>(cx, paused, |view, cx| {
            view.active = true;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(
            pending_frames(cx, paused),
            0,
            "reduced motion stops the frame loop"
        );
    }

    #[gpui_kit::test]
    fn marquee_text_resets_phase_on_text_change_and_stays_within_bounds_in_ltr_and_rtl(
        cx: &mut TestAppContext,
    ) {
        let id = ElementId::from("test-marquee");
        assert_ne!(
            marquee_animation_key(&id, LONG_TEXT, 30),
            marquee_animation_key(&id, OTHER_TEXT, 30),
            "a text change re-keys the animation so it restarts at phase 0"
        );
        assert_eq!(
            marquee_phase_state(0.0, 160.0).offset_px,
            0.0,
            "phase 0 renders flush at the start edge"
        );

        for rtl in [false, true] {
            let window = cx.open_window(size(px(400.), px(60.)), move |_, _| {
                MarqueeHarness::new(LONG_TEXT, true, rtl, NARROW)
            });
            let window: AnyWindowHandle = window.into();
            settle(cx, window);
            let (width, labels) = cx
                .update_window(window, |_, window, cx| {
                    window.render_frame(cx);
                    (
                        window.find("test-marquee").bounds().size.width,
                        texts(window)
                            .iter()
                            .map(|text| text.text().to_owned())
                            .collect::<Vec<_>>(),
                    )
                })
                .unwrap();
            assert!(
                width <= px(120.5),
                "container stays clipped inside {NARROW:?} (rtl={rtl})"
            );
            assert!(
                labels.iter().any(|label| label == LONG_TEXT),
                "registers the visible title (rtl={rtl})"
            );

            update_view::<MarqueeHarness>(cx, window, |view, cx| {
                view.text = OTHER_TEXT.to_owned().into();
                cx.notify();
            });
            settle(cx, window);
            let (width, labels) = cx
                .update_window(window, |_, window, cx| {
                    window.render_frame(cx);
                    (
                        window.find("test-marquee").bounds().size.width,
                        texts(window)
                            .iter()
                            .map(|text| text.text().to_owned())
                            .collect::<Vec<_>>(),
                    )
                })
                .unwrap();
            assert!(
                width <= px(120.5),
                "container stays clipped after a text change (rtl={rtl})"
            );
            assert!(
                labels.iter().any(|label| label == OTHER_TEXT),
                "renders the new title (rtl={rtl})"
            );
        }
    }

    /// While the title is actively scrolling, `texts(window)` must only ever report
    /// bounds inside the clipped container: a mounted (unclipped) text child used to
    /// record the full overflowing string width and break viewport audits.
    #[gpui_kit::test]
    fn scrolling_marquee_keeps_recorded_text_bounds_strictly_inside_container(
        cx: &mut TestAppContext,
    ) {
        let long_text = "W".repeat(200);
        for rtl in [false, true] {
            let text = long_text.clone();
            let window = cx.open_window(size(px(400.), px(60.)), move |_, _| {
                MarqueeHarness::new(&text, true, rtl, NARROW)
            });
            let window: AnyWindowHandle = window.into();
            settle(cx, window);

            cx.executor().advance_clock(Duration::from_secs(2));
            let frames = cx
                .update_window(window, |_, window, cx| window.simulate_next_frame(cx))
                .unwrap();
            assert!(
                frames > 0,
                "an overflowing active title animates in scrolling_line (rtl={rtl})"
            );
            cx.run_until_parked();

            let (width, snapshots) = cx
                .update_window(window, |_, window, cx| {
                    window.render_frame(cx);
                    (
                        window.find("test-marquee").bounds().size.width,
                        texts(window),
                    )
                })
                .unwrap();
            assert!(
                width <= px(120.5),
                "the marquee container stays clipped inside {NARROW:?} (rtl={rtl})"
            );
            assert!(
                snapshots
                    .iter()
                    .any(|snapshot| snapshot.text() == long_text),
                "the scrolling title is still registered (rtl={rtl})"
            );
            for snapshot in snapshots {
                let bounds = snapshot.bounds();
                assert!(
                    bounds.left() >= px(-0.5)
                        && bounds.right() <= px(120.5)
                        && bounds.size.width <= px(120.5),
                    "recorded text bounds stay inside the 120px container (rtl={rtl}): {bounds:?}"
                );
            }
        }
    }
}
