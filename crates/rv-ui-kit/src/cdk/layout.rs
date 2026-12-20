//! Responsive viewport breakpoints and window-size observers.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::{Context, Pixels, Size, Subscription, Window};

const BREAKPOINT_SM_PX: f32 = 600.0;
const BREAKPOINT_MD_PX: f32 = 960.0;
const BREAKPOINT_LG_PX: f32 = 1280.0;
const BREAKPOINT_XL_PX: f32 = 1920.0;

/// Responsive width breakpoint matching standard desktop/handset tiers plus custom ranges.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Breakpoint {
    /// Narrow panes and compact drawers (`< 600 px`).
    XSmall,
    /// Compact side-by-side or split view (`600..960 px`).
    Small,
    /// Standard single-window workbench (`960..1280 px`).
    Medium,
    /// Wide desktop workbench (`1280..1920 px`).
    Large,
    /// Ultrawide / multi-column desktop (`>= 1920 px`).
    XLarge,
    /// Custom inclusive-min, exclusive-max pixel width range.
    Custom {
        min_width: u32,
        max_width: Option<u32>,
    },
}

impl Breakpoint {
    /// All five canonical breakpoints in ascending width order.
    pub const STANDARD: [Self; 5] = [
        Self::XSmall,
        Self::Small,
        Self::Medium,
        Self::Large,
        Self::XLarge,
    ];

    /// Creates a custom minimum-width breakpoint (`width >= min_width_px`).
    pub const fn at_least(min_width_px: u32) -> Self {
        Self::Custom {
            min_width: min_width_px,
            max_width: None,
        }
    }

    /// Creates a custom upper-bound breakpoint (`width < max_width_px`).
    pub const fn below(max_width_px: u32) -> Self {
        Self::Custom {
            min_width: 0,
            max_width: Some(max_width_px),
        }
    }

    /// Creates a custom half-open width range (`min_width_px <= width < max_width_px`).
    pub const fn between(min_width_px: u32, max_width_px: u32) -> Self {
        Self::Custom {
            min_width: min_width_px,
            max_width: Some(max_width_px),
        }
    }

    /// Returns `(min_px, optional_exclusive_max_px)` for this breakpoint.
    pub const fn bounds_px(self) -> (f32, Option<f32>) {
        match self {
            Self::XSmall => (0.0, Some(BREAKPOINT_SM_PX)),
            Self::Small => (BREAKPOINT_SM_PX, Some(BREAKPOINT_MD_PX)),
            Self::Medium => (BREAKPOINT_MD_PX, Some(BREAKPOINT_LG_PX)),
            Self::Large => (BREAKPOINT_LG_PX, Some(BREAKPOINT_XL_PX)),
            Self::XLarge => (BREAKPOINT_XL_PX, None),
            Self::Custom {
                min_width,
                max_width,
            } => (
                min_width as f32,
                match max_width {
                    Some(max) => Some(max as f32),
                    None => None,
                },
            ),
        }
    }

    /// Returns `true` when `width` falls inside this breakpoint's pixel bounds.
    pub fn matches_width(self, width: Pixels) -> bool {
        let w = width.as_f32();
        let (min_px, max_px) = self.bounds_px();
        w >= min_px && max_px.is_none_or(|max| w < max)
    }

    /// Returns `true` when `size.width` falls inside this breakpoint's pixel bounds.
    pub fn matches_size(self, size: Size<Pixels>) -> bool {
        self.matches_width(size.width)
    }

    /// Classifies `width` into one of the five canonical [`Breakpoint::STANDARD`] tiers.
    pub fn from_width(width: Pixels) -> Self {
        let w = width.as_f32();
        if w < BREAKPOINT_SM_PX {
            Self::XSmall
        } else if w < BREAKPOINT_MD_PX {
            Self::Small
        } else if w < BREAKPOINT_LG_PX {
            Self::Medium
        } else if w < BREAKPOINT_XL_PX {
            Self::Large
        } else {
            Self::XLarge
        }
    }

    /// Canonical identifier label for this breakpoint.
    pub fn label(self) -> String {
        match self {
            Self::XSmall => "xsmall".to_owned(),
            Self::Small => "small".to_owned(),
            Self::Medium => "medium".to_owned(),
            Self::Large => "large".to_owned(),
            Self::XLarge => "xlarge".to_owned(),
            Self::Custom {
                min_width,
                max_width: Some(max),
            } => format!("custom-{min_width}..{max}"),
            Self::Custom {
                min_width,
                max_width: None,
            } => format!("custom-{min_width}+"),
        }
    }
}

/// Snapshot of which observed [`Breakpoint`]s currently match the viewport width.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BreakpointState {
    /// `true` when at least one observed breakpoint matches.
    pub matches: bool,
    /// First matching observed breakpoint (or standard tier if populated), if any.
    pub active: Option<Breakpoint>,
    /// Per-breakpoint match state map.
    pub breakpoints: BTreeMap<Breakpoint, bool>,
}

impl BreakpointState {
    /// Returns `true` when `bp` is present and currently matched.
    pub fn is_matched(&self, bp: Breakpoint) -> bool {
        self.breakpoints.get(&bp).copied().unwrap_or(false)
    }

    /// Returns the active matched breakpoint, if any.
    pub const fn active_breakpoint(&self) -> Option<Breakpoint> {
        self.active
    }

    /// Returns `true` when any watched breakpoint currently matches.
    pub const fn matches_any(&self) -> bool {
        self.matches
    }
}

type BreakpointListener = Rc<dyn Fn(&BreakpointState)>;

/// Evaluates and observes [`Breakpoint`] state across window or container widths.
#[derive(Clone)]
pub struct BreakpointObserver {
    watched: Vec<Breakpoint>,
    state: BreakpointState,
    next_listener_id: u64,
    listeners: Vec<(u64, BreakpointListener)>,
}

impl std::fmt::Debug for BreakpointObserver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BreakpointObserver")
            .field("watched", &self.watched)
            .field("state", &self.state)
            .finish()
    }
}

impl Default for BreakpointObserver {
    fn default() -> Self {
        Self::standard()
    }
}

impl BreakpointObserver {
    /// Creates an observer watching the given `breakpoints` (deduplicated in input order).
    pub fn new(breakpoints: impl IntoIterator<Item = Breakpoint>) -> Self {
        let mut watched = Vec::new();
        for bp in breakpoints {
            if !watched.contains(&bp) {
                watched.push(bp);
            }
        }
        Self {
            watched,
            state: BreakpointState::default(),
            next_listener_id: 1,
            listeners: Vec::new(),
        }
    }

    /// Creates an observer watching all five [`Breakpoint::STANDARD`] breakpoints.
    pub fn standard() -> Self {
        Self::new(Breakpoint::STANDARD)
    }

    /// Returns the watched breakpoint list.
    pub fn breakpoints(&self) -> &[Breakpoint] {
        &self.watched
    }

    /// Returns the last observed [`BreakpointState`].
    pub fn state(&self) -> &BreakpointState {
        &self.state
    }

    /// Pure evaluation of watched breakpoints against `width`.
    pub fn evaluate(&self, width: Pixels) -> BreakpointState {
        let mut breakpoints = BTreeMap::new();
        let mut matches = false;
        let mut active = None;
        for &bp in &self.watched {
            let matched = bp.matches_width(width);
            breakpoints.insert(bp, matched);
            if matched {
                matches = true;
                active.get_or_insert(bp);
            }
        }
        BreakpointState {
            matches,
            active,
            breakpoints,
        }
    }

    /// Pure evaluation against `window.viewport_size().width`.
    pub fn evaluate_window(&self, window: &Window) -> BreakpointState {
        self.evaluate(window.viewport_size().width)
    }

    /// Returns `true` if any breakpoint in `breakpoints` matches `width`.
    pub fn is_matched(&self, breakpoints: &[Breakpoint], width: Pixels) -> bool {
        breakpoints.iter().any(|bp| bp.matches_width(width))
    }

    /// Updates internal state against `width` and returns `Some(state)` only when the state changed.
    pub fn observe_width(&mut self, width: Pixels) -> Option<BreakpointState> {
        let next = self.evaluate(width);
        if next == self.state {
            return None;
        }
        self.state = next.clone();
        let snapshot: Vec<_> = self.listeners.iter().map(|(_, cb)| Rc::clone(cb)).collect();
        for cb in snapshot {
            cb(&next);
        }
        Some(next)
    }

    /// Updates internal state against `size.width` and returns `Some(state)` only when changed.
    pub fn observe_size(&mut self, size: Size<Pixels>) -> Option<BreakpointState> {
        self.observe_width(size.width)
    }

    /// Updates internal state against `window.viewport_size().width`.
    pub fn observe_window_once(&mut self, window: &Window) -> Option<BreakpointState> {
        self.observe_width(window.viewport_size().width)
    }

    /// Registers a listener invoked whenever [`Self::observe_width`] detects a transition.
    pub fn on_change(&mut self, listener: impl Fn(&BreakpointState) + 'static) -> u64 {
        let id = self.next_listener_id;
        self.next_listener_id = self.next_listener_id.wrapping_add(1).max(1);
        self.listeners.push((id, Rc::new(listener)));
        id
    }

    /// Removes a previously registered listener id.
    pub fn remove_listener(&mut self, id: u64) -> bool {
        let before = self.listeners.len();
        self.listeners.retain(|(entry_id, _)| *entry_id != id);
        self.listeners.len() != before
    }

    /// Subscribes to `cx.observe_window_bounds(window, ...)` and invokes `on_change` whenever
    /// the resolved [`BreakpointState`] changes across window resizes.
    pub fn attach_window<V: 'static>(
        breakpoints: impl IntoIterator<Item = Breakpoint>,
        window: &mut Window,
        cx: &mut Context<V>,
        mut on_change: impl FnMut(&mut V, &BreakpointState, &mut Window, &mut Context<V>) + 'static,
    ) -> Subscription {
        let mut observer = Self::new(breakpoints);
        observer.observe_window_once(window);
        cx.observe_window_bounds(window, move |view, window, cx| {
            if let Some(next) = observer.observe_window_once(window) {
                on_change(view, &next, window, cx);
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{
        AppContext as _, EmptyView, IntoElement, Render, Styled as _, TestAppContext, div, px, size,
    };
    use std::cell::RefCell;

    #[test]
    fn breakpoints_classify_widths_and_custom_ranges() {
        assert_eq!(Breakpoint::from_width(px(360.)), Breakpoint::XSmall);
        assert_eq!(Breakpoint::from_width(px(599.)), Breakpoint::XSmall);
        assert_eq!(Breakpoint::from_width(px(600.)), Breakpoint::Small);
        assert_eq!(Breakpoint::from_width(px(959.)), Breakpoint::Small);
        assert_eq!(Breakpoint::from_width(px(960.)), Breakpoint::Medium);
        assert_eq!(Breakpoint::from_width(px(1279.)), Breakpoint::Medium);
        assert_eq!(Breakpoint::from_width(px(1280.)), Breakpoint::Large);
        assert_eq!(Breakpoint::from_width(px(1919.)), Breakpoint::Large);
        assert_eq!(Breakpoint::from_width(px(1920.)), Breakpoint::XLarge);

        let compact_drawer = Breakpoint::below(720);
        assert!(compact_drawer.matches_width(px(719.)));
        assert!(!compact_drawer.matches_width(px(720.)));

        let wide_split = Breakpoint::at_least(1100);
        assert!(!wide_split.matches_width(px(1099.)));
        assert!(wide_split.matches_width(px(1100.)));

        let mid_band = Breakpoint::between(720, 1100);
        assert!(!mid_band.matches_width(px(719.)));
        assert!(mid_band.matches_width(px(900.)));
        assert!(!mid_band.matches_width(px(1100.)));

        let mut observer = BreakpointObserver::standard();
        let transitions = Rc::new(RefCell::new(Vec::<Option<Breakpoint>>::new()));
        let t_ref = Rc::clone(&transitions);
        let id = observer.on_change(move |st| {
            t_ref.borrow_mut().push(st.active_breakpoint());
        });

        assert!(observer.observe_width(px(500.)).is_some());
        assert!(observer.observe_width(px(550.)).is_none());
        assert!(observer.observe_width(px(1024.)).is_some());
        assert!(observer.observe_width(px(1440.)).is_some());
        assert!(observer.state().is_matched(Breakpoint::Large));
        assert!(observer.state().matches_any());
        assert!(observer.is_matched(&[Breakpoint::Large, Breakpoint::XLarge], px(1440.)));
        assert!(observer.remove_listener(id));

        assert_eq!(
            transitions.borrow().as_slice(),
            &[
                Some(Breakpoint::XSmall),
                Some(Breakpoint::Medium),
                Some(Breakpoint::Large),
            ]
        );
    }

    #[gpui_kit::test]
    fn breakpoint_observer_attach_window_emits_only_on_breakpoint_transitions(
        cx: &mut TestAppContext,
    ) {
        struct ResizeHarness {
            _sub: Subscription,
        }
        impl Render for ResizeHarness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full()
            }
        }

        let seen = Rc::new(RefCell::new(Vec::new()));
        let seen_for_view = Rc::clone(&seen);
        let (window, _) = crate::test_support::open_test_window(
            cx,
            Some(size(px(1000.), px(600.))),
            move |window, cx| {
                cx.new(|cx| {
                    let seen_cb = Rc::clone(&seen_for_view);
                    let _sub = BreakpointObserver::attach_window(
                        Breakpoint::STANDARD,
                        window,
                        cx,
                        move |_, st, _, _| {
                            seen_cb.borrow_mut().push(st.active_breakpoint());
                        },
                    );
                    ResizeHarness { _sub }
                })
            },
        );

        // Still Medium (960..1280): no transition callback.
        cx.simulate_window_resize(window, size(px(1100.), px(600.)));
        assert!(seen.borrow().is_empty());

        // Shrink to XSmall (< 600): triggers transition.
        cx.simulate_window_resize(window, size(px(480.), px(600.)));
        assert_eq!(seen.borrow().as_slice(), &[Some(Breakpoint::XSmall)]);

        // Expand to XLarge (>= 1920): triggers transition.
        cx.simulate_window_resize(window, size(px(1960.), px(600.)));
        assert_eq!(
            seen.borrow().as_slice(),
            &[Some(Breakpoint::XSmall), Some(Breakpoint::XLarge)]
        );
        let _ = cx.add_window(|_, _| EmptyView);
    }
}
