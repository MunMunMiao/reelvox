use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::base::{LayoutDirection, TransitionId};
use gpui_kit::{App, Bounds, ElementId, Pixels, Size, Window};

use crate::motion;

/// Layout signature detecting container resizes, RTL flips, rem-size changes, and tab counts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutSig {
    pub size: Size<Pixels>,
    pub rtl: bool,
    pub rem_bits: u32,
    pub count: usize,
}

impl LayoutSig {
    pub fn new(size: Size<Pixels>, rtl: bool, rem_size: Pixels, count: usize) -> Self {
        Self {
            size,
            rtl,
            rem_bits: rem_size.as_f32().to_bits(),
            count,
        }
    }
}

/// Retained measurement cache for [`SlidingIndicator`] updated via `ElementExt::on_prepaint`.
#[derive(Clone, Debug, Default)]
pub struct IndicatorLayoutCache {
    container_bounds: Option<Bounds<Pixels>>,
    item_bounds: Vec<Option<Bounds<Pixels>>>,
    last_sig: Option<LayoutSig>,
    snap_next: bool,
}

impl IndicatorLayoutCache {
    pub fn container_bounds(&self) -> Option<Bounds<Pixels>> {
        self.container_bounds
    }

    pub fn item_bounds(&self, index: usize) -> Option<Bounds<Pixels>> {
        self.item_bounds.get(index).copied().flatten()
    }

    pub fn last_sig(&self) -> Option<LayoutSig> {
        self.last_sig
    }

    /// Returns tab `index` bounds relative to the container's origin, if both were measured.
    pub fn relative_bounds(&self, index: usize) -> Option<Bounds<Pixels>> {
        let container = self.container_bounds?;
        let item = self.item_bounds.get(index).copied().flatten()?;
        Some(Bounds::new(item.origin - container.origin, item.size))
    }

    /// Invalidates cached bounds and forces the next spring sample to snap synchronously.
    pub fn invalidate(&mut self) {
        self.container_bounds = None;
        self.item_bounds.clear();
        self.last_sig = None;
        self.snap_next = true;
    }
}

/// Output of [`SlidingIndicator::sample`] for one render frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IndicatorSample {
    /// Spring-interpolated container-relative bounds (`Some` when measured and animating).
    pub bounds: Option<Bounds<Pixels>>,
    /// `true` on Frame 1 or under `reduce_motion`, when the caller renders the static indicator.
    pub use_static: bool,
}

/// Stateless helpers driving shared `on_prepaint`-measured sliding tab indicators with a
/// Frame-1 static contract, `LayoutSig` synchronous snaps, and `reduce_motion` compatibility.
#[derive(Clone, Copy, Debug)]
pub struct SlidingIndicator;

impl SlidingIndicator {
    /// Returns the keyed [`IndicatorLayoutCache`] handle for a tablist element `id`.
    pub fn use_cache(
        id: impl Into<ElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> Rc<RefCell<IndicatorLayoutCache>> {
        window
            .use_keyed_state((id.into(), "sliding-indicator-cache"), cx, |_, _| {
                Rc::new(RefCell::new(IndicatorLayoutCache::default()))
            })
            .read(cx)
            .clone()
    }

    /// Evaluates the current indicator geometry for `selected_index`.
    ///
    /// Returns `use_static: true` (`bounds: None`) on Frame 1, when layout axes (`rtl`, `rem_size`,
    /// `count`) just changed, when `selected_index` is `None`, or when `!motion::should_animate(cx)`.
    pub fn sample(
        id: impl Into<TransitionId>,
        cache: &Rc<RefCell<IndicatorLayoutCache>>,
        selected_index: Option<usize>,
        count: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> IndicatorSample {
        let rtl = LayoutDirection::global(cx).is_rtl();
        let rem_bits = window.rem_size().as_f32().to_bits();
        {
            let mut inner = cache.borrow_mut();
            if let Some(prev) = inner.last_sig
                && (prev.rtl != rtl || prev.rem_bits != rem_bits || prev.count != count)
            {
                inner.container_bounds = None;
                inner.item_bounds.clear();
                inner.snap_next = true;
            }
            if inner.item_bounds.len() != count {
                inner.item_bounds.resize(count, None);
            }
        }

        if !motion::should_animate(cx) {
            return IndicatorSample {
                bounds: None,
                use_static: true,
            };
        }

        let target = selected_index.and_then(|ix| cache.borrow().relative_bounds(ix));
        let Some(target) = target else {
            return IndicatorSample {
                bounds: None,
                use_static: true,
            };
        };

        let snap = {
            let mut inner = cache.borrow_mut();
            std::mem::take(&mut inner.snap_next)
        };
        let policy = motion::spring_indicator_px().with_travel(!snap);
        let bounds = motion::sample_spring_bounds(id, target, policy, window, cx);
        IndicatorSample {
            bounds: Some(bounds),
            use_static: false,
        }
    }

    /// Builds the `.on_prepaint(...)` callback for the tablist container (or inner scroll content).
    pub fn container_prepaint(
        cache: Rc<RefCell<IndicatorLayoutCache>>,
        count: usize,
        window: &Window,
        cx: &App,
    ) -> impl FnOnce(Bounds<Pixels>, &mut Window, &mut App) + 'static {
        let rtl = LayoutDirection::global(cx).is_rtl();
        let rem_size = window.rem_size();
        let animate = motion::should_animate(cx);
        move |bounds, window, _| {
            let mut inner = cache.borrow_mut();
            let was_unmeasured = inner.container_bounds.is_none();
            let sig = LayoutSig::new(bounds.size, rtl, rem_size, count);
            let sig_changed = inner.last_sig != Some(sig);
            if sig_changed {
                inner.snap_next = true;
                inner.last_sig = Some(sig);
            }
            inner.container_bounds = Some(bounds);
            if animate && (was_unmeasured || sig_changed) {
                window.request_animation_frame();
            }
        }
    }

    /// Builds the `.on_prepaint(...)` callback for tab item `index`.
    pub fn item_prepaint(
        cache: Rc<RefCell<IndicatorLayoutCache>>,
        index: usize,
    ) -> impl FnOnce(Bounds<Pixels>, &mut Window, &mut App) + 'static {
        move |bounds, _, _| {
            let mut inner = cache.borrow_mut();
            if index >= inner.item_bounds.len() {
                inner.item_bounds.resize(index + 1, None);
            }
            inner.item_bounds[index] = Some(bounds);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui_kit::base::ElementExt as _;
    use gpui_kit::prelude::*;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        Context, IntoElement, Render, TestAppContext, TestSupportExt as _, div, point, px, size,
    };

    use super::*;

    #[gpui_kit::test]
    fn sliding_indicator_satisfies_frame1_static_travel_layout_snap_and_reduce_motion(
        cx: &mut TestAppContext,
    ) {
        struct TabsHarness {
            selected: usize,
            widths: [f32; 2],
            samples: Rc<RefCell<Vec<IndicatorSample>>>,
        }

        impl Render for TabsHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let cache = SlidingIndicator::use_cache("test-tabs", window, cx);
                let sample = SlidingIndicator::sample(
                    ("test-tabs", "ind"),
                    &cache,
                    Some(self.selected),
                    2,
                    window,
                    cx,
                );
                self.samples.borrow_mut().push(sample);

                div().size_full().flex().items_start().child(
                    div()
                        .id("test-tabs")
                        .test_support()
                        .relative()
                        .flex()
                        .gap(px(8.))
                        .on_prepaint(SlidingIndicator::container_prepaint(
                            Rc::clone(&cache),
                            2,
                            window,
                            cx,
                        ))
                        .when_some(sample.bounds, |this, b| {
                            this.child(
                                div()
                                    .id("sliding-ind")
                                    .test_support()
                                    .absolute()
                                    .left(b.origin.x)
                                    .top(b.origin.y)
                                    .w(b.size.width)
                                    .h(b.size.height),
                            )
                        })
                        .child(
                            div()
                                .id("tab-0")
                                .test_support()
                                .w(px(self.widths[0]))
                                .h(px(28.))
                                .on_prepaint(SlidingIndicator::item_prepaint(Rc::clone(&cache), 0)),
                        )
                        .child(
                            div()
                                .id("tab-1")
                                .test_support()
                                .w(px(self.widths[1]))
                                .h(px(28.))
                                .on_prepaint(SlidingIndicator::item_prepaint(cache, 1)),
                        ),
                )
            }
        }

        cx.update(|cx| cx.set_reduce_motion(false));
        let samples = Rc::new(RefCell::new(Vec::new()));
        let (window, view) =
            crate::test_support::open_test_window(cx, Some(size(px(320.), px(80.))), {
                let samples = Rc::clone(&samples);
                move |_, cx| {
                    cx.new(|_| TabsHarness {
                        selected: 0,
                        widths: [60.0, 90.0],
                        samples,
                    })
                }
            });

        // Frame 1 (rendered during window open) uses static fallback and schedules frame 2.
        cx.update_window(window, |_, window, cx| {
            let first = *samples.borrow().first().expect("frame 1 sampled");
            assert!(first.use_static);
            assert!(first.bounds.is_none());

            // Frame 2 adopts measured bounds synchronously (`snap_next` clears travel).
            let _ = window.simulate_next_frame(cx);
            window.render_frame(cx);
            let second = *samples.borrow().last().unwrap();
            assert!(!second.use_static);
            assert_eq!(
                second.bounds,
                Some(Bounds::new(point(px(0.), px(0.)), size(px(60.), px(28.))))
            );
            assert_eq!(window.simulate_next_frame(cx), 0);
        })
        .unwrap();

        // Switch selection to tab 1 -> animates smoothly across 80 ms -> settles at (68, 0, 90, 28).
        view.update(cx, |v, cx| {
            v.selected = 1;
            cx.notify();
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.simulate_next_frame(cx) > 0);
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_millis(80));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let mid = samples.borrow().last().unwrap().bounds.unwrap();
            assert!(mid.origin.x > px(0.) && mid.origin.x < px(68.), "{mid:?}");
        })
        .unwrap();
        cx.executor().advance_clock(Duration::from_millis(400));
        cx.update_window(window, |_, window, cx| {
            let _ = window.simulate_next_frame(cx);
            window.render_frame(cx);
            assert_eq!(
                samples.borrow().last().unwrap().bounds,
                Some(Bounds::new(point(px(68.), px(0.)), size(px(90.), px(28.))))
            );
            let _ = window.simulate_next_frame(cx);
            window.render_frame(cx);
            assert_eq!(window.simulate_next_frame(cx), 0);
        })
        .unwrap();

        // LayoutSig resize snaps synchronously without phantom travel.
        view.update(cx, |v, cx| {
            v.widths = [80.0, 90.0];
            cx.notify();
        });
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let _ = window.simulate_next_frame(cx);
            window.render_frame(cx);
            assert_eq!(
                samples.borrow().last().unwrap().bounds,
                Some(Bounds::new(point(px(88.), px(0.)), size(px(90.), px(28.))))
            );
        })
        .unwrap();

        // Reduce motion returns static fallback immediately with 0 pending frames.
        cx.update(|cx| cx.set_reduce_motion(true));
        view.update(cx, |v, cx| {
            v.selected = 0;
            cx.notify();
        });
        cx.update_window(window, |_, window, cx| {
            let _ = window.simulate_next_frame(cx);
            window.render_frame(cx);
            assert!(samples.borrow().last().unwrap().use_static);
            assert_eq!(window.simulate_next_frame(cx), 0);
        })
        .unwrap();
    }
}
