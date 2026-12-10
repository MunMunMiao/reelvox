//! Pure deterministic drag-intent arbitration.
//!
//! The engine takes the current pointer, smoothed velocity, every item's *current frame*
//! spring-animated pixel rectangle, and the candidate solver result, and decides whether the
//! pointer is merging, deliberately holding at an edge, or asking for a footprint reflow.
//! No GPUI types and no wall-clock reads live here, so every rule is unit-testable.

use std::collections::HashMap;

use rv_core::{CanvasSizePx, GROUP_HEADER_HEIGHT_PX, GridRect};

use super::model::{ConstraintsResolver, SpringboardConfig, SpringboardItem};
use super::solver;

/// Below this speed a heading vector carries no intent.
const MIN_SPEED: f32 = 45.0;
/// Minimum alignment for an edge-strip "moving inward" hold.
const EDGE_INWARD_MIN_DOT: f32 = 0.30;
/// Maximum target distance for an edge-strip hold.
const EDGE_INWARD_MAX_DIST: f32 = 600.0;
/// Minimum speed for the displaced-neighbour heading guard.
const HEADING_MIN_SPEED: f32 = 50.0;
/// Minimum alignment for the displaced-neighbour heading guard.
const HEADING_MIN_DOT: f32 = 0.58;
/// Maximum displaced-neighbour distance for the heading guard.
const HEADING_MAX_DIST: f32 = 420.0;
/// The merge core never shrinks below this on either axis.
const MIN_CORE_PX: f32 = 12.0;
/// A group's tab bar occupies at most this fraction of its height.
const TAB_BAR_MAX_FRACTION: f32 = 0.35;

/// A stage-local visual rectangle in pixels (`x = 0` is the visual left edge).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VisualRect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub w: f32,
    /// Height.
    pub h: f32,
}

impl VisualRect {
    /// Whether `(px, py)` lies inside the rectangle.
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    /// Center point.
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }
}

/// Smoothed pointer position and velocity, all in visual stage-local pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PointerKinematics {
    /// Last pointer x.
    pub x: f32,
    /// Last pointer y.
    pub y: f32,
    /// Smoothed velocity x in pixels/second.
    pub vx: f32,
    /// Smoothed velocity y in pixels/second.
    pub vy: f32,
    /// Engine time of the last pointer move, in milliseconds.
    pub last_move_ms: f64,
}

impl PointerKinematics {
    /// Exponential moving average velocity update on a pointer move.
    pub fn on_move(&mut self, x: f32, y: f32, now_ms: f64) {
        let dt = (now_ms - self.last_move_ms) / 1000.0;
        if (0.004..0.25).contains(&dt) {
            let inst_x = (x - self.x) / dt as f32;
            let inst_y = (y - self.y) / dt as f32;
            self.vx = 0.45 * self.vx + 0.55 * inst_x;
            self.vy = 0.45 * self.vy + 0.55 * inst_y;
        }
        self.x = x;
        self.y = y;
        self.last_move_ms = now_ms;
    }

    /// Stationary decay: after 35 ms with no move, velocity halves roughly every 38 ms.
    pub fn decay(&mut self, now_ms: f64, dt_s: f64) {
        if now_ms - self.last_move_ms <= 35.0 {
            return;
        }
        let factor = (-dt_s.clamp(0.0, 0.25) * 18.0).exp() as f32;
        self.vx *= factor;
        self.vy *= factor;
        if self.speed() < 5.0 {
            self.vx = 0.0;
            self.vy = 0.0;
        }
    }

    /// Current smoothed speed in pixels/second.
    pub fn speed(&self) -> f32 {
        self.vx.hypot(self.vy)
    }
}

/// Which region of an item the pointer currently occupies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitZone {
    /// A group's tab strip: instant merge.
    TabBar,
    /// The inner core: dwell-to-merge.
    MergeCore,
    /// The outer rim: quick dodge / reflow territory.
    EdgeStrip,
}

/// Partitions `rect` around `pointer`.
///
/// Returns `None` when the pointer is outside the item.
pub fn hit_zone(
    pointer: (f32, f32),
    rect: VisualRect,
    is_group: bool,
    group_header_h: f32,
    edge_strip_ratio: f32,
    edge_strip_max_px: f32,
) -> Option<HitZone> {
    if !rect.contains(pointer.0, pointer.1) {
        return None;
    }
    if is_group {
        let tab_bar_h = group_header_h.clamp(0.0, rect.h * TAB_BAR_MAX_FRACTION);
        if pointer.1 <= rect.y + tab_bar_h {
            return Some(HitZone::TabBar);
        }
    }
    let mut inset_x = (rect.w * edge_strip_ratio).min(edge_strip_max_px);
    let mut inset_y = (rect.h * edge_strip_ratio).min(edge_strip_max_px);
    if rect.w - 2.0 * inset_x < MIN_CORE_PX {
        inset_x = ((rect.w - MIN_CORE_PX) * 0.5).max(0.0);
    }
    if rect.h - 2.0 * inset_y < MIN_CORE_PX {
        inset_y = ((rect.h - MIN_CORE_PX) * 0.5).max(0.0);
    }
    let in_core = pointer.0 >= rect.x + inset_x
        && pointer.0 <= rect.x + rect.w - inset_x
        && pointer.1 >= rect.y + inset_y
        && pointer.1 <= rect.y + rect.h - inset_y;
    Some(if in_core {
        HitZone::MergeCore
    } else {
        HitZone::EdgeStrip
    })
}

/// Whether the pointer is moving toward `rect`'s center fast enough and straight enough.
pub fn is_heading_toward(
    px: f32,
    py: f32,
    vx: f32,
    vy: f32,
    rect: VisualRect,
    min_dot: f32,
    max_dist: f32,
) -> bool {
    let speed = vx.hypot(vy);
    if speed < MIN_SPEED {
        return false;
    }
    let (cx, cy) = rect.center();
    let dx = cx - px;
    let dy = cy - py;
    let dist = dx.hypot(dy);
    if !(1.0..=max_dist).contains(&dist) {
        return false;
    }
    (vx * dx + vy * dy) / (speed * dist) >= min_dot
}

/// A merge dwell that has started but not necessarily locked.
#[derive(Debug, Clone, PartialEq)]
pub struct DwellState {
    /// Item being merged into.
    pub target_id: String,
    /// Engine time the dwell started, in milliseconds.
    pub start_ms: f64,
    /// Whether the merge locked instantly (tab-bar hit) instead of dwelling.
    pub instant: bool,
}

impl DwellState {
    /// Locked fraction in `0.0..=1.0`.
    pub fn progress(&self, now_ms: f64, dwell_ms: u64) -> f32 {
        if dwell_ms == 0 {
            return 1.0;
        }
        ((now_ms - self.start_ms) / dwell_ms as f64).clamp(0.0, 1.0) as f32
    }
}

/// A candidate reflow that is stable but not yet committed.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingReflow {
    /// Candidate layout.
    pub items: Vec<SpringboardItem>,
    /// Engine time the candidate first became stable, in milliseconds.
    pub stable_since_ms: f64,
}

/// Everything the arbitration ladder carries between pointer moves and ticks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DragIntentState {
    /// Active merge dwell, if any.
    pub dwell: Option<DwellState>,
    /// A reflow waiting out its debounce window.
    pub pending_reflow: Option<PendingReflow>,
    /// Item the pointer would merge into if released now.
    pub merge_target_id: Option<String>,
    /// Layout currently previewed under the drag.
    pub preview_items: Vec<SpringboardItem>,
}

/// One tear-off session's identity.
#[derive(Debug, Clone, Copy)]
pub struct TearIntent<'a> {
    /// Source group id.
    pub group_id: &'a str,
    /// Tab being torn out.
    pub tab_id: &'a str,
    /// New tile id assigned to the torn-off tab.
    pub new_item_id: &'a str,
    /// Default span of the torn-off tile.
    pub default_span: (u16, u16),
    /// Logical grid cell under the pointer (`0..max_cols`, `0..max_rows`).
    pub pointer_cell: (i32, i32),
}

/// Immutable snapshot fed to [`evaluate`].
pub struct IntentInput<'a> {
    /// Engine time in milliseconds (virtual-clock accumulated).
    pub now_ms: f64,
    /// Pointer in visual stage-local pixels.
    pub pointer: (f32, f32),
    /// Smoothed velocity in visual pixels/second.
    pub velocity: (f32, f32),
    /// Items as committed before the drag started.
    pub rest_items: &'a [SpringboardItem],
    /// Item being moved.
    pub active_id: &'a str,
    /// Tabs carried by the moving item (or the single torn-off tab).
    pub source_tab_ids: &'a [String],
    /// Presence selects the tear-off solver.
    pub tear: Option<TearIntent<'a>>,
    /// Candidate grid rectangle for the active item.
    pub desired_rect: GridRect,
    /// Current-frame visual rectangle of every resting item.
    pub visual_rects: &'a HashMap<String, VisualRect>,
    /// Component configuration.
    pub config: &'a SpringboardConfig,
    /// Live stage size in pixels.
    pub stage_px: CanvasSizePx,
    /// Per-tab constraints.
    pub constraints: &'a ConstraintsResolver,
}

impl std::fmt::Debug for IntentInput<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("IntentInput")
            .field("now_ms", &self.now_ms)
            .field("pointer", &self.pointer)
            .field("velocity", &self.velocity)
            .field("active_id", &self.active_id)
            .field("desired_rect", &self.desired_rect)
            .finish_non_exhaustive()
    }
}

/// Runs the four-priority ladder and returns whether any published state changed.
pub fn evaluate(state: &mut DragIntentState, input: &IntentInput<'_>) -> bool {
    let before = state.clone();
    if state.preview_items.is_empty() && !input.rest_items.is_empty() {
        state.preview_items = input.rest_items.to_vec();
    }
    evaluate_ladder(state, input);
    *state != before
}

fn excluded(id: &str, input: &IntentInput<'_>) -> bool {
    id == input.active_id || input.tear.is_some_and(|tear| id == tear.new_item_id)
}

fn merge_feasible(input: &IntentInput<'_>, target_id: &str) -> bool {
    solver::merge_items(
        input.rest_items,
        input.source_tab_ids,
        target_id,
        input.config.scaling_mode,
        input.stage_px,
        input.constraints,
    )
    .is_some()
}

fn freeze_to_rest(state: &mut DragIntentState, input: &IntentInput<'_>) {
    state.preview_items = input.rest_items.to_vec();
    state.pending_reflow = None;
}

fn evaluate_ladder(state: &mut DragIntentState, input: &IntentInput<'_>) {
    let hovered = input.rest_items.iter().find_map(|item| {
        if excluded(item.id(), input) {
            return None;
        }
        let rect = *input.visual_rects.get(item.id())?;
        let zone = hit_zone(
            input.pointer,
            rect,
            item.is_group(),
            GROUP_HEADER_HEIGHT_PX as f32,
            input.config.edge_strip_ratio,
            input.config.edge_strip_max_px,
        )?;
        Some((item.id().to_owned(), rect, zone))
    });

    if let Some((target_id, rect, zone)) = hovered.clone() {
        match zone {
            HitZone::TabBar => {
                if merge_feasible(input, &target_id) {
                    freeze_to_rest(state, input);
                    if state.merge_target_id.as_deref() != Some(target_id.as_str()) {
                        state.dwell = Some(DwellState {
                            target_id: target_id.clone(),
                            start_ms: input.now_ms - input.config.merge_dwell_ms as f64,
                            instant: true,
                        });
                    }
                    state.merge_target_id = Some(target_id);
                    return;
                }
            }
            HitZone::MergeCore => {
                if merge_feasible(input, &target_id) {
                    freeze_to_rest(state, input);
                    if state.merge_target_id.as_deref() == Some(target_id.as_str()) {
                        return;
                    }
                    let start_ms = state
                        .dwell
                        .as_ref()
                        .filter(|dwell| dwell.target_id == target_id)
                        .map_or(input.now_ms, |dwell| dwell.start_ms);
                    let dwell = DwellState {
                        target_id: target_id.clone(),
                        start_ms,
                        instant: false,
                    };
                    let progress = dwell.progress(input.now_ms, input.config.merge_dwell_ms);
                    state.merge_target_id = (progress >= 1.0).then_some(target_id);
                    state.dwell = Some(dwell);
                    return;
                }
            }
            HitZone::EdgeStrip => {
                if is_heading_toward(
                    input.pointer.0,
                    input.pointer.1,
                    input.velocity.0,
                    input.velocity.1,
                    rect,
                    EDGE_INWARD_MIN_DOT,
                    EDGE_INWARD_MAX_DIST,
                ) {
                    // Moving inward across the outer rim: hold steady, never kick the target.
                    state.dwell = None;
                    state.merge_target_id = None;
                    return;
                }
            }
        }
    }

    // Priority 4: footprint reflow (and lazy carve for a torn-off tab).
    state.dwell = None;
    state.merge_target_id = None;
    let Some(candidate) = solve_candidate(input) else {
        state.pending_reflow = None;
        return;
    };

    let displaced: Vec<&SpringboardItem> = candidate
        .iter()
        .filter(|candidate| {
            if excluded(candidate.id(), input) {
                return false;
            }
            if input
                .tear
                .is_some_and(|tear| candidate.id() == tear.group_id)
            {
                return false;
            }
            state
                .preview_items
                .iter()
                .find(|previous| previous.id() == candidate.id())
                .is_none_or(|previous| previous.rect() != candidate.rect())
        })
        .collect();

    let speed = input.velocity.0.hypot(input.velocity.1);
    let pointer_outside = !input
        .rest_items
        .iter()
        .filter(|item| !excluded(item.id(), input))
        .any(|item| {
            input
                .visual_rects
                .get(item.id())
                .is_some_and(|rect| rect.contains(input.pointer.0, input.pointer.1))
        });
    let blocked_by_heading = pointer_outside
        && speed > HEADING_MIN_SPEED
        && displaced.iter().any(|neighbour| {
            input.visual_rects.get(neighbour.id()).is_some_and(|rect| {
                is_heading_toward(
                    input.pointer.0,
                    input.pointer.1,
                    input.velocity.0,
                    input.velocity.1,
                    *rect,
                    HEADING_MIN_DOT,
                    HEADING_MAX_DIST,
                )
            })
        });
    if blocked_by_heading {
        state.pending_reflow = None;
        return;
    }

    if displaced.is_empty() {
        state.pending_reflow = None;
        state.preview_items = candidate;
        return;
    }

    let stable = state
        .pending_reflow
        .as_ref()
        .is_some_and(|pending| same_layout(&pending.items, &candidate));
    if stable {
        let start_ms = state
            .pending_reflow
            .as_ref()
            .map_or(input.now_ms, |pending| pending.stable_since_ms);
        if input.now_ms - start_ms >= input.config.reflow_debounce_ms as f64 {
            state.pending_reflow = None;
            state.preview_items = candidate;
        }
    } else {
        state.pending_reflow = Some(PendingReflow {
            items: candidate,
            stable_since_ms: input.now_ms,
        });
    }
}

fn solve_candidate(input: &IntentInput<'_>) -> Option<Vec<SpringboardItem>> {
    match input.tear {
        Some(tear) => solver::tear_off_standalone(
            input.rest_items,
            tear.group_id,
            tear.tab_id,
            tear.new_item_id,
            tear.default_span,
            tear.pointer_cell,
            input.config.scaling_mode,
            input.stage_px,
            input.constraints,
        ),
        None => solver::solve_dodge_nearest(
            input.rest_items,
            input.active_id,
            input.desired_rect,
            input.config.scaling_mode,
            input.stage_px,
            input.constraints,
        ),
    }
}

fn same_layout(left: &[SpringboardItem], right: &[SpringboardItem]) -> bool {
    left.len() == right.len()
        && left.iter().all(|item| {
            right
                .iter()
                .find(|other| other.id() == item.id())
                .is_some_and(|other| other == item)
        })
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use rv_core::rect_pixel_bounds;

    use super::*;
    use crate::components::springboard::model::{SpringboardItem, TileConstraints};

    fn stage() -> CanvasSizePx {
        CanvasSizePx {
            width: 1600,
            height: 1080,
        }
    }

    fn constraints() -> ConstraintsResolver {
        Rc::new(|_tab: &str, _span| TileConstraints {
            min_w: 120,
            min_h: 80,
            preferred_max_h: None,
        })
    }

    fn tall_constraints() -> ConstraintsResolver {
        Rc::new(|tab: &str, _span| {
            if tab == "library-tab" {
                TileConstraints {
                    min_w: 400,
                    min_h: 2_400,
                    preferred_max_h: None,
                }
            } else {
                TileConstraints {
                    min_w: 200,
                    min_h: 56,
                    preferred_max_h: None,
                }
            }
        })
    }

    fn tile(id: &str, tab: &str, rect: GridRect) -> SpringboardItem {
        SpringboardItem::Tile {
            id: id.to_owned(),
            tab_id: tab.to_owned(),
            rect,
        }
    }

    fn visual(items: &[SpringboardItem]) -> HashMap<String, VisualRect> {
        let stage = stage();
        items
            .iter()
            .map(|item| {
                let (x, y, w, h) = rect_pixel_bounds(item.rect(), stage);
                (item.id().to_owned(), VisualRect { x, y, w, h })
            })
            .collect()
    }

    fn mirrored(rects: &HashMap<String, VisualRect>) -> HashMap<String, VisualRect> {
        let stage_w = stage().width as f32;
        rects
            .iter()
            .map(|(id, rect)| {
                (
                    id.clone(),
                    VisualRect {
                        x: stage_w - rect.x - rect.w,
                        y: rect.y,
                        w: rect.w,
                        h: rect.h,
                    },
                )
            })
            .collect()
    }

    fn config() -> SpringboardConfig {
        SpringboardConfig::default()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "test helper mirrors the IntentInput fields so each test reads as one scenario"
    )]
    fn run_at(
        state: &mut DragIntentState,
        items: &[SpringboardItem],
        rects: &HashMap<String, VisualRect>,
        config: &SpringboardConfig,
        constraints: &ConstraintsResolver,
        active_id: &str,
        desired: GridRect,
        now_ms: f64,
        pointer: (f32, f32),
        velocity: (f32, f32),
    ) {
        let mut input = input(
            items,
            rects,
            config,
            constraints,
            active_id,
            pointer,
            velocity,
            desired,
        );
        input.now_ms = now_ms;
        evaluate(state, &input);
    }

    fn input<'a>(
        items: &'a [SpringboardItem],
        rects: &'a HashMap<String, VisualRect>,
        config: &'a SpringboardConfig,
        constraints: &'a ConstraintsResolver,
        active_id: &'a str,
        pointer: (f32, f32),
        velocity: (f32, f32),
        desired_rect: GridRect,
    ) -> IntentInput<'a> {
        IntentInput {
            now_ms: 0.0,
            pointer,
            velocity,
            rest_items: items,
            active_id,
            source_tab_ids: std::slice::from_ref(&items[0].tab_ids()[0]),
            tear: None,
            desired_rect,
            visual_rects: rects,
            config,
            stage_px: stage(),
            constraints,
        }
    }

    #[test]
    fn heading_guard_prevents_a_premature_kick_in_ltr_and_rtl() {
        let items = [
            tile("library", "library-tab", GridRect::new(0, 0, 32, 28)),
            tile("lyrics", "lyrics-tab", GridRect::new(32, 0, 16, 28)),
        ];
        let constraints = constraints();
        let config = config();
        let desired = GridRect::new(4, 0, 32, 28);

        // LTR.
        let ltr_rects = visual(&items);
        let lyrics = ltr_rects["lyrics"];
        let ltr_pointer = (lyrics.x - 5.0, lyrics.y + lyrics.h * 0.5);
        let ltr_input = input(
            &items,
            &ltr_rects,
            &config,
            &constraints,
            "library",
            ltr_pointer,
            (900.0, 0.0),
            desired,
        );
        let mut state = DragIntentState::default();
        evaluate(&mut state, &ltr_input);
        assert_eq!(
            state.preview_items, items,
            "the guard must not kick lyrics before the pointer arrives"
        );
        assert!(state.pending_reflow.is_none());

        // The same geometry in the mirrored RTL visual frame.
        let rtl_rects = mirrored(&ltr_rects);
        let lyrics = rtl_rects["lyrics"];
        let pointer = (lyrics.x + lyrics.w + 5.0, lyrics.y + lyrics.h * 0.5);
        let rtl_input = input(
            &items,
            &rtl_rects,
            &config,
            &constraints,
            "library",
            pointer,
            (-900.0, 0.0),
            desired,
        );
        let mut state = DragIntentState::default();
        evaluate(&mut state, &rtl_input);
        assert_eq!(state.preview_items, items, "RTL must mirror the same guard");
        assert!(state.pending_reflow.is_none());

        // Moving away disables the guard, so a feasible reflow candidate is staged.
        let loose_items = [
            tile("library", "library-tab", GridRect::new(0, 0, 24, 16)),
            tile("lyrics", "lyrics-tab", GridRect::new(24, 0, 24, 16)),
        ];
        let loose_rects = visual(&loose_items);
        let loose_lyrics = loose_rects["lyrics"];
        let away_pointer = (loose_lyrics.x - 5.0, loose_lyrics.y + loose_lyrics.h * 0.5);
        let away = input(
            &loose_items,
            &loose_rects,
            &config,
            &constraints,
            "library",
            away_pointer,
            (-900.0, 0.0),
            GridRect::new(4, 0, 24, 16),
        );
        let mut state = DragIntentState::default();
        evaluate(&mut state, &away);
        assert!(
            state.pending_reflow.is_some() || state.preview_items != loose_items,
            "a non-inward drag still reflows"
        );
    }

    #[test]
    fn tab_bar_hit_locks_an_instant_merge_and_an_infeasible_merge_falls_through() {
        let group = SpringboardItem::Group {
            id: "group".to_owned(),
            tab_ids: vec!["group-a".to_owned(), "group-b".to_owned()],
            active_tab_id: "group-a".to_owned(),
            rect: GridRect::new(16, 0, 32, 18),
        };
        let max = tile("library", "library-tab", GridRect::new(0, 0, 16, 14));
        let items = [max.clone(), group.clone()];
        let constraints = constraints();
        let config = config();
        let rects = visual(&items);
        let tab_bar_point = (rects["group"].x + 40.0, rects["group"].y + 5.0);
        let tab_input = input(
            &items,
            &rects,
            &config,
            &constraints,
            "library",
            tab_bar_point,
            (0.0, 0.0),
            max.rect(),
        );
        let mut state = DragIntentState::default();
        evaluate(&mut state, &tab_input);
        assert_eq!(state.merge_target_id.as_deref(), Some("group"));
        assert_eq!(state.preview_items, items, "the target stays frozen");

        // Infeasible: a very tall library cannot join a 4-row player strip.
        let player = tile("player", "player-tab", GridRect::new(0, 0, 48, 4));
        let library = tile("library", "library-tab", GridRect::new(0, 4, 32, 28));
        let items = [library.clone(), player.clone()];
        let constraints = tall_constraints();
        let rects = visual(&items);
        let core_point = (
            rects["player"].x + rects["player"].w * 0.5,
            rects["player"].y + 20.0,
        );
        let inside = input(
            &items,
            &rects,
            &config,
            &constraints,
            "library",
            core_point,
            (0.0, 0.0),
            library.rect(),
        );
        let mut state = DragIntentState::default();
        evaluate(&mut state, &inside);
        assert!(state.dwell.is_none(), "no fake merge progress");
        assert!(state.merge_target_id.is_none());
    }

    #[test]
    fn merge_core_charges_for_180ms_then_locks_and_an_edge_move_cancels() {
        let target = tile("library", "library-tab", GridRect::new(16, 0, 32, 28));
        let chat = tile("chat", "chat-tab", GridRect::new(0, 0, 16, 14));
        let items = [chat.clone(), target];
        let constraints = constraints();
        let config = config();
        let rects = visual(&items);
        let core_point = (rects["library"].x + 40.0, rects["library"].y + 80.0);
        let mut state = DragIntentState::default();

        run_at(
            &mut state,
            &items,
            &rects,
            &config,
            &constraints,
            "chat",
            chat.rect(),
            0.0,
            core_point,
            (0.0, 0.0),
        );
        let dwell = state.dwell.clone().expect("the dwell starts on the core");
        assert_eq!(dwell.progress(0.0, 180), 0.0);
        assert!(state.merge_target_id.is_none());

        run_at(
            &mut state,
            &items,
            &rects,
            &config,
            &constraints,
            "chat",
            chat.rect(),
            160.0,
            core_point,
            (0.0, 0.0),
        );
        let dwell = state.dwell.clone().expect("still charging");
        assert!(dwell.progress(160.0, 180) > 0.8);
        assert!(
            state.merge_target_id.is_none(),
            "must not lock before 180 ms"
        );

        run_at(
            &mut state,
            &items,
            &rects,
            &config,
            &constraints,
            "chat",
            chat.rect(),
            180.0,
            core_point,
            (0.0, 0.0),
        );
        assert_eq!(state.merge_target_id.as_deref(), Some("library"));
        assert!(state.dwell.is_some());

        // Moving out to the outer edge with no inward velocity cancels the merge.
        let edge_point = (rects["library"].x + 3.0, rects["library"].y + 120.0);
        run_at(
            &mut state,
            &items,
            &rects,
            &config,
            &constraints,
            "chat",
            chat.rect(),
            200.0,
            edge_point,
            (0.0, 0.0),
        );
        assert!(state.merge_target_id.is_none());
        assert!(state.dwell.is_none());
    }

    #[test]
    fn edge_strip_holds_inward_motion_and_debounces_reflow() {
        let a = tile("library", "library-tab", GridRect::new(0, 0, 24, 16));
        let b = tile("lyrics", "lyrics-tab", GridRect::new(24, 0, 24, 16));
        let items = [a.clone(), b];
        let constraints = constraints();
        let config = config();
        let rects = visual(&items);
        let edge_point = (rects["lyrics"].x + 3.0, rects["lyrics"].y + 60.0);
        let desired = GridRect::new(4, 0, 24, 16);

        // Moving inward across the edge strip: hold, do not kick.
        let inward = input(
            &items,
            &rects,
            &config,
            &constraints,
            "library",
            edge_point,
            (800.0, 0.0),
            desired,
        );
        let mut state = DragIntentState::default();
        evaluate(&mut state, &inward);
        assert_eq!(state.preview_items, items);

        // Paused in the edge strip: reflow candidate debounces for 110 ms.
        run_at(
            &mut state,
            &items,
            &rects,
            &config,
            &constraints,
            "library",
            desired,
            0.0,
            edge_point,
            (0.0, 0.0),
        );
        assert!(state.pending_reflow.is_some());
        assert_eq!(state.preview_items, items);
        run_at(
            &mut state,
            &items,
            &rects,
            &config,
            &constraints,
            "library",
            desired,
            109.0,
            edge_point,
            (0.0, 0.0),
        );
        assert_eq!(state.preview_items, items, "debounce not elapsed yet");
        run_at(
            &mut state,
            &items,
            &rects,
            &config,
            &constraints,
            "library",
            desired,
            110.0,
            edge_point,
            (0.0, 0.0),
        );
        assert_ne!(state.preview_items, items, "reflow commits at 110 ms");

        // Into empty space it commits immediately (no displaced neighbours).
        let empty_items = [tile("library", "library-tab", GridRect::new(0, 0, 24, 16))];
        let empty_rects = visual(&empty_items);
        let empty_desired = GridRect::new(0, 16, 24, 16);
        let immediate = input(
            &empty_items,
            &empty_rects,
            &config,
            &constraints,
            "library",
            (
                rects["library"].x + 100.0,
                rects["library"].y + rects["library"].h + 40.0,
            ),
            (0.0, 0.0),
            empty_desired,
        );
        let mut state = DragIntentState::default();
        evaluate(&mut state, &immediate);
        assert!(state.pending_reflow.is_none());
        assert_ne!(state.preview_items, empty_items);
    }

    #[test]
    fn stationary_velocity_decays_and_releases_the_heading_guard() {
        let rect = VisualRect {
            x: 400.0,
            y: 0.0,
            w: 200.0,
            h: 200.0,
        };
        let mut kinematics = PointerKinematics::default();
        kinematics.on_move(0.0, 0.0, 0.0);
        kinematics.on_move(100.0, 0.0, 100.0);
        let pointer = (300.0, 100.0);
        assert!(is_heading_toward(
            pointer.0,
            pointer.1,
            kinematics.vx,
            kinematics.vy,
            rect,
            HEADING_MIN_DOT,
            HEADING_MAX_DIST,
        ));

        let mut now = 100.0;
        while kinematics.speed() >= 5.0 && now < 2_000.0 {
            now += 16.0;
            kinematics.decay(now, 0.016);
        }
        assert_eq!(kinematics.speed(), 0.0);
        assert!(!is_heading_toward(
            pointer.0,
            pointer.1,
            kinematics.vx,
            kinematics.vy,
            rect,
            HEADING_MIN_DOT,
            HEADING_MAX_DIST,
        ));
    }
}
