//! Structured UI tree dumper and geometric layout invariant helpers built on
//! `gpui_kit::base::test_support::{snapshots, texts}`.
//!
//! Exports a deterministic JSON snapshot (`path`, `role`, `label`, `value`,
//! `text`, `bounds`, `visible`, `focused`, `disabled`) and geometric anti-overlap,
//! viewport-containment, and anti-clipping assertions for `rv-ui` views.

use std::collections::{HashMap, HashSet};

use gpui_kit::base::test_support::{ElementSnapshot, TextSnapshot, snapshots, texts};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{Bounds, ElementId, Pixels, SharedString, Window};
use serde::{Deserialize, Serialize};

/// Floating overlay/popover/modal scopes that render in separate paint layers
/// above the base workbench shell.
const OVERLAY_LAYER_IDS: &[&str] = &[
    "settings-dialog-scrim",
    "mcp-import-backdrop",
    "import-dialog",
    "quit-guard",
    "clear-confirm-dialog",
    "image-viewer",
    "command-center-popover",
    "right-drawer",
    "toast-overlay",
    "worklist-actions",
    "track-context-menu-layer",
    "track-context-menu",
    "column-header-context-menu",
    "dock-move-to-menu",
    "player-volume-popover",
    "player-volume-drag-readout",
    "chat-history-menu",
    "chat-model-effort-popover",
    "chat-plus-menu",
    "chat-skill-popover",
    "status-signal-chain-popover",
    "canvas-palette-popover",
    "canvas-presets-popover",
];

/// Horizontal scroll containers where child width may intentionally exceed the
/// container box along the X axis before GPU scroll masking.
const HORIZONTAL_SCROLL_PREFIXES: &[&str] = &[
    "worklist-tabs",
    "track-table-view",
    "track-table-hscroll",
    "chat-code-scroll-",
];

/// Scrollable viewport containers whose off-axis children are intentionally
/// scrolled and masked rather than statically fitted inside the container box.
const SCROLL_CONTAINER_PREFIXES: &[&str] = &[
    "worklist-tabs",
    "track-table-view",
    "track-table-hscroll",
    "chat-transcript",
    "chat-code-scroll-",
    "command-results",
    "settings-sidebar-scroll",
    "settings-content-scroll",
    "providers-list",
    "mcp-list",
    "skills-list",
    "track-properties-scroll-",
    "multi-properties-scroll-",
    "transcode-scroll-",
    "status-signal-stage-list",
    "import-selected-paths-list",
];

fn round_px(value: f32) -> f32 {
    let rounded = (value * 100.0).round() / 100.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

/// Rounded logical-pixel rectangle in window coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RectSnapshot {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl RectSnapshot {
    pub fn from_bounds(bounds: Bounds<Pixels>) -> Self {
        Self {
            x: round_px(bounds.origin.x.as_f32()),
            y: round_px(bounds.origin.y.as_f32()),
            width: round_px(bounds.size.width.as_f32()),
            height: round_px(bounds.size.height.as_f32()),
        }
    }

    pub fn from_viewport(window: &Window) -> Self {
        let viewport_size = window.viewport_size();
        Self {
            x: 0.0,
            y: 0.0,
            width: round_px(viewport_size.width.as_f32()),
            height: round_px(viewport_size.height.as_f32()),
        }
    }

    pub fn right(self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(self) -> f32 {
        self.y + self.height
    }

    pub fn area(self) -> f32 {
        self.width.max(0.0) * self.height.max(0.0)
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right > left && bottom > top {
            Some(Self {
                x: round_px(left),
                y: round_px(top),
                width: round_px(right - left),
                height: round_px(bottom - top),
            })
        } else {
            None
        }
    }

    pub fn contains_rect(self, inner: Self, tolerance: f32) -> bool {
        inner.x >= self.x - tolerance
            && inner.y >= self.y - tolerance
            && inner.right() <= self.right() + tolerance
            && inner.bottom() <= self.bottom() + tolerance
    }
}

/// Deterministic JSON node combining observed element accessibility state and
/// painted text geometry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiNodeSnapshot {
    pub path: Vec<String>,
    pub role: Option<String>,
    pub label: Option<String>,
    pub value: Option<String>,
    pub text: Option<String>,
    pub bounds: RectSnapshot,
    pub visible: bool,
    pub focused: Option<bool>,
    pub disabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alternative: Option<bool>,
}

/// Complete deterministic UI tree dump for a rendered GPUI window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiTreeSnapshot {
    pub viewport: RectSnapshot,
    pub nodes: Vec<UiNodeSnapshot>,
}

impl UiTreeSnapshot {
    /// Capture observed elements and painted texts from the window's last drawn frame.
    pub fn capture(window: &Window) -> Self {
        let viewport = RectSnapshot::from_viewport(window);

        let raw_elements = snapshots(window);
        let raw_texts = texts(window);

        let mut direct_texts: HashMap<Vec<String>, Vec<String>> = HashMap::new();
        for text_snap in &raw_texts {
            if !text_snap.is_alternative() && !text_snap.text().is_empty() {
                direct_texts
                    .entry(normalize_path(text_snap.path()))
                    .or_default()
                    .push(text_snap.text().to_owned());
            }
        }

        let mut invisible_paths: HashSet<Vec<String>> = HashSet::new();
        let mut nodes = Vec::with_capacity(raw_elements.len() + raw_texts.len());

        for elem in &raw_elements {
            let path = normalize_path(elem.path());
            if !elem.visible() {
                invisible_paths.insert(path.clone());
            }
            let text = direct_texts.get(&path).map(|parts| parts.join(" "));
            nodes.push(element_to_node(elem, path, text));
        }

        for text_snap in &raw_texts {
            let path = normalize_path(text_snap.path());
            let ancestor_hidden =
                (1..=path.len()).any(|len| invisible_paths.contains(&path[..len]));
            nodes.push(text_to_node(text_snap, path, ancestor_hidden));
        }

        nodes.sort_by(|a, b| {
            a.bounds
                .y
                .total_cmp(&b.bounds.y)
                .then_with(|| a.bounds.x.total_cmp(&b.bounds.x))
                .then_with(|| a.path.cmp(&b.path))
                .then_with(|| a.role.cmp(&b.role))
                .then_with(|| a.label.cmp(&b.label))
                .then_with(|| a.text.cmp(&b.text))
                .then_with(|| a.bounds.width.total_cmp(&b.bounds.width))
                .then_with(|| a.bounds.height.total_cmp(&b.bounds.height))
        });

        Self { viewport, nodes }
    }

    /// Serialize the UI tree to pretty-printed deterministic JSON.
    pub fn to_json_pretty(&self) -> String {
        serde_json::to_string_pretty(self).expect("serialize UiTreeSnapshot")
    }

    /// Find an observed element node whose trailing segment matches `id`.
    pub fn find_element(&self, id: &str) -> Option<&UiNodeSnapshot> {
        self.nodes.iter().find(|node| {
            (node.role.is_some() || node.alternative.is_none())
                && node.path.last().map(String::as_str) == Some(id)
        })
    }
}

fn format_element_id(id: &ElementId) -> String {
    match id {
        ElementId::View(_) => "<view>".to_owned(),
        ElementId::FocusHandle(_) => "<focus>".to_owned(),
        ElementId::Uuid(_) => "<uuid>".to_owned(),
        ElementId::CodeLocation(loc) => format!("<loc:{}:{}>", loc.file(), loc.line()),
        other => other.to_string(),
    }
}

fn normalize_path(path: &[ElementId]) -> Vec<String> {
    path.iter().map(format_element_id).collect()
}

fn element_to_node(
    elem: &ElementSnapshot,
    path: Vec<String>,
    direct_text: Option<String>,
) -> UiNodeSnapshot {
    // Calling `elem.focused()` intentionally validates GPUI Kit focus-binding hygiene:
    // if an element advertises `Action::Focus` without `.test_support()` before
    // `.track_focus(&handle)`, `elem.focused()` panics immediately.
    let focused = elem.focused();
    UiNodeSnapshot {
        path,
        role: elem.role().map(|role| format!("{role:?}")),
        label: elem.label().map(str::to_owned),
        value: elem.value().map(str::to_owned),
        text: direct_text,
        bounds: RectSnapshot::from_bounds(elem.bounds()),
        visible: elem.visible(),
        focused,
        disabled: elem.disabled(),
        alternative: None,
    }
}

fn text_to_node(
    text_snap: &TextSnapshot,
    path: Vec<String>,
    ancestor_hidden: bool,
) -> UiNodeSnapshot {
    UiNodeSnapshot {
        path,
        role: None,
        label: None,
        value: None,
        text: Some(text_snap.text().to_owned()),
        bounds: RectSnapshot::from_bounds(text_snap.bounds()),
        visible: text_snap.visible() && !ancestor_hidden,
        focused: None,
        disabled: None,
        alternative: text_snap.is_alternative().then_some(true),
    }
}

/// Capture a deterministic [`UiTreeSnapshot`] from `window`'s last completed frame.
pub fn capture_ui_tree(window: &Window) -> UiTreeSnapshot {
    UiTreeSnapshot::capture(window)
}

/// Export `window`'s last completed frame as pretty-printed deterministic JSON.
pub fn dump_ui_tree_json(window: &Window) -> String {
    UiTreeSnapshot::capture(window).to_json_pretty()
}

fn hsla_to_hex(color: gpui_kit::Hsla) -> Option<String> {
    let rgba = gpui_kit::Rgba::from(color);
    if rgba.a <= 0.004 {
        return None;
    }
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    if rgba.a < 0.995 {
        Some(format!("#{r:02X}{g:02X}{b:02X}@{:.2}", rgba.a))
    } else {
        Some(format!("#{r:02X}{g:02X}{b:02X}"))
    }
}

/// Computed CSS-like box style of one painted GPUI quad in logical CSS pixels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PaintedQuadSnapshot {
    pub bounds: RectSnapshot,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_color: Option<String>,
    pub border_widths: [f32; 4],
    pub corner_radii: [f32; 4],
    pub clip_bounds: RectSnapshot,
}

/// Complete CSS-like DOM + painted box-model snapshot for 1:1 Sketch diffing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CssAuditSnapshot {
    pub viewport: RectSnapshot,
    pub rem_px: f32,
    pub scale_factor: f32,
    pub nodes: Vec<UiNodeSnapshot>,
    pub quads: Vec<PaintedQuadSnapshot>,
    pub text_overlap_count: usize,
}

/// Capture full DOM nodes, painted text runs, and CSS box-model quads from `window`.
pub fn dump_css_audit_json(window: &Window) -> String {
    let tree = UiTreeSnapshot::capture(window);
    let scale = window.scale_factor().max(1.0);
    let inv = 1.0 / scale;
    let to_rect = |b: Bounds<gpui_kit::ScaledPixels>| RectSnapshot {
        x: round_px(b.origin.x.0 * inv),
        y: round_px(b.origin.y.0 * inv),
        width: round_px(b.size.width.0 * inv),
        height: round_px(b.size.height.0 * inv),
    };
    let quads = window
        .painted_quads()
        .iter()
        .map(|quad| {
            let bw = [
                round_px(quad.border_widths.top.0 * inv),
                round_px(quad.border_widths.right.0 * inv),
                round_px(quad.border_widths.bottom.0 * inv),
                round_px(quad.border_widths.left.0 * inv),
            ];
            let has_border = bw.iter().any(|w| *w > 0.0);
            PaintedQuadSnapshot {
                bounds: to_rect(quad.bounds),
                bg: quad.background.as_solid().and_then(hsla_to_hex),
                border_color: if has_border {
                    hsla_to_hex(quad.border_color)
                } else {
                    None
                },
                border_widths: bw,
                corner_radii: [
                    round_px(quad.corner_radii.top_left.0 * inv),
                    round_px(quad.corner_radii.top_right.0 * inv),
                    round_px(quad.corner_radii.bottom_right.0 * inv),
                    round_px(quad.corner_radii.bottom_left.0 * inv),
                ],
                clip_bounds: to_rect(quad.content_mask.bounds),
            }
        })
        .collect();
    let text_overlap_count = find_unexpected_text_overlaps(window, None).len();
    let snapshot = CssAuditSnapshot {
        viewport: tree.viewport,
        rem_px: round_px(window.rem_size().as_f32()),
        scale_factor: round_px(scale),
        nodes: tree.nodes,
        quads,
        text_overlap_count,
    };
    serde_json::to_string_pretty(&snapshot).expect("serialize CssAuditSnapshot")
}

/// Details of two visible painted text runs colliding in the same paint layer.
#[derive(Clone, Debug, PartialEq)]
pub struct TextOverlapViolation {
    pub first_text: String,
    pub first_path: Vec<String>,
    pub first_bounds: RectSnapshot,
    pub second_text: String,
    pub second_path: Vec<String>,
    pub second_bounds: RectSnapshot,
    pub intersection: RectSnapshot,
}

fn paint_layer(path: &[String]) -> Option<&str> {
    path.iter().rev().map(String::as_str).find(|segment| {
        OVERLAY_LAYER_IDS.contains(segment)
            || segment.starts_with("canvas-body-shield-")
            || (segment.starts_with("dock-group-") && segment.ends_with("-context-menu"))
    })
}

fn is_duplicate_text_instrumentation(
    a_path: &[String],
    a_text: &str,
    b_path: &[String],
    b_text: &str,
) -> bool {
    let path_nested = a_path.starts_with(b_path) || b_path.starts_with(a_path);
    let text_nested = a_text == b_text || a_text.contains(b_text) || b_text.contains(a_text);
    path_nested && text_nested
}

fn collect_invisible_paths(elems: &[ElementSnapshot]) -> HashSet<Vec<ElementId>> {
    elems
        .iter()
        .filter(|e| !e.visible())
        .map(|e| e.path().to_vec())
        .collect()
}

fn has_invisible_ancestor(path: &[ElementId], invisible: &HashSet<Vec<ElementId>>) -> bool {
    (1..=path.len()).any(|len| invisible.contains(&path[..len]))
}

/// Detect unexpected collisions among visible, non-alternative painted text runs.
pub fn find_unexpected_text_overlaps(
    window: &Window,
    scope: Option<&str>,
) -> Vec<TextOverlapViolation> {
    let raw_elements = snapshots(window);
    let invisible_paths = collect_invisible_paths(&raw_elements);

    let candidates: Vec<(Vec<String>, String, RectSnapshot)> = texts(window)
        .into_iter()
        .filter_map(|snap| {
            if !snap.visible()
                || snap.is_alternative()
                || snap.text().trim().is_empty()
                || has_invisible_ancestor(snap.path(), &invisible_paths)
            {
                return None;
            }
            let rect = RectSnapshot::from_bounds(snap.bounds());
            if rect.width <= 1.0 || rect.height <= 1.0 {
                return None;
            }
            let norm = normalize_path(snap.path());
            if let Some(scope_id) = scope
                && !norm.iter().any(|segment| segment == scope_id)
            {
                return None;
            }
            Some((norm, snap.text().to_owned(), rect))
        })
        .collect();

    find_overlaps_in_candidates(&candidates)
}

/// Pure geometric overlap check used by [`find_unexpected_text_overlaps`] and unit tests.
pub fn find_overlaps_in_candidates(
    candidates: &[(Vec<String>, String, RectSnapshot)],
) -> Vec<TextOverlapViolation> {
    let mut violations = Vec::new();
    for i in 0..candidates.len() {
        for j in (i + 1)..candidates.len() {
            let (path_a, text_a, rect_a) = &candidates[i];
            let (path_b, text_b, rect_b) = &candidates[j];

            if paint_layer(path_a) != paint_layer(path_b) {
                continue;
            }
            if is_duplicate_text_instrumentation(path_a, text_a, path_b, text_b) {
                continue;
            }
            let Some(inter) = rect_a.intersection(*rect_b) else {
                continue;
            };
            let min_height = rect_a.height.min(rect_b.height);
            let min_area = rect_a.area().min(rect_b.area()).max(1.0);
            // Allow minor glyph kerning / line-leading box touch (<= 2px horizontal or
            // <= 3px / 22% of line height vertical), flagging genuine collisions.
            if inter.width > 2.0
                && inter.height > (min_height * 0.22).max(3.0)
                && (inter.area() / min_area) > 0.08
            {
                violations.push(TextOverlapViolation {
                    first_text: text_a.clone(),
                    first_path: path_a.clone(),
                    first_bounds: *rect_a,
                    second_text: text_b.clone(),
                    second_path: path_b.clone(),
                    second_bounds: *rect_b,
                    intersection: inter,
                });
            }
        }
    }
    violations
}

/// Assert that no two visible painted text runs unexpectedly overlap within `scope`
/// (or across the whole window when `scope` is `None`).
#[track_caller]
pub fn assert_no_unexpected_text_overlap(window: &Window, scope: Option<&str>) {
    let violations = find_unexpected_text_overlaps(window, scope);
    assert!(
        violations.is_empty(),
        "unexpected text overlap(s) in scope {:?}: {:#?}",
        scope,
        violations
    );
}

/// Assert that every target element in `ids` exists, has positive area, and lies
/// completely inside the window viewport.
#[track_caller]
pub fn assert_within_viewport(window: &Window, ids: &[&str]) {
    let viewport = RectSnapshot::from_viewport(window);
    for &id in ids {
        let snap = window.find(SharedString::from(id.to_owned()));
        let rect = RectSnapshot::from_bounds(snap.bounds());
        assert!(
            rect.width > 0.0 && rect.height > 0.0,
            "element {id:?} (path {:?}) has empty bounds {rect:?}",
            snap.path()
        );
        assert!(
            viewport.contains_rect(rect, 0.75),
            "element {id:?} (path {:?}) bounds {rect:?} exceed viewport {viewport:?}",
            snap.path()
        );
    }
}

fn is_scroll_container_id(segment: &str) -> bool {
    is_dock_group_tabs(segment)
        || SCROLL_CONTAINER_PREFIXES
            .iter()
            .any(|prefix| segment == *prefix || segment.starts_with(prefix))
}

fn is_dock_group_tabs(segment: &str) -> bool {
    segment.starts_with("dock-group-") && segment.ends_with("-tabs")
}

fn is_horizontal_scroll_id(segment: &str) -> bool {
    is_dock_group_tabs(segment)
        || HORIZONTAL_SCROLL_PREFIXES
            .iter()
            .any(|prefix| segment == *prefix || segment.starts_with(prefix))
}

/// Assert that `container_id` and every visible observed descendant element and
/// visible painted text run inside `container_id` stay contained within both
/// `container_id` and the window viewport:
/// - Non-scrolled descendants/texts must fit fully (X and Y) inside `container_id`
///   and the viewport.
/// - Vertically scrolled descendants/texts (not inside a horizontal scroll container)
///   must still fit horizontally (`x` and `right`) inside `container_id` and the viewport.
#[track_caller]
pub fn assert_subtree_contained(window: &Window, container_id: &str) {
    let viewport = RectSnapshot::from_viewport(window);
    let container_snap = window.find(SharedString::from(container_id.to_owned()));
    let container_rect = RectSnapshot::from_bounds(container_snap.bounds());
    assert!(
        container_snap.visible(),
        "container {container_id:?} is not visible ({container_rect:?})"
    );
    assert!(
        viewport.contains_rect(container_rect, 1.0),
        "container {container_id:?} ({container_rect:?}) exceeds viewport {viewport:?}"
    );
    let container_norm = normalize_path(container_snap.path());
    let container_layer = paint_layer(&container_norm);

    let all_elements = snapshots(window);
    let invisible_paths = collect_invisible_paths(&all_elements);

    let check_descendant = |kind: &str, desc: &str, norm: &[String], rect: RectSnapshot| {
        let Some(pos) = norm.iter().position(|seg| seg == container_id) else {
            return;
        };
        if paint_layer(norm) != container_layer {
            return;
        }
        let inner = &norm[(pos + 1)..];
        if inner.iter().any(|seg| is_horizontal_scroll_id(seg)) {
            return;
        }
        let in_vertical_scroll = inner.iter().any(|seg| is_scroll_container_id(seg));
        let tol = 1.5;
        if in_vertical_scroll {
            assert!(
                rect.x >= container_rect.x - tol && rect.right() <= container_rect.right() + tol,
                "{kind} {desc:?} (path {norm:?}, bounds {rect:?}) horizontally overflows container {container_id:?} ({container_rect:?})"
            );
            assert!(
                rect.x >= viewport.x - tol && rect.right() <= viewport.right() + tol,
                "{kind} {desc:?} (path {norm:?}, bounds {rect:?}) horizontally overflows viewport {viewport:?}"
            );
        } else {
            assert!(
                container_rect.contains_rect(rect, tol),
                "{kind} {desc:?} (path {norm:?}, bounds {rect:?}) overflows container {container_id:?} ({container_rect:?})"
            );
            assert!(
                viewport.contains_rect(rect, tol),
                "{kind} {desc:?} (path {norm:?}, bounds {rect:?}) overflows viewport {viewport:?}"
            );
        }
    };

    for elem in &all_elements {
        if !elem.visible() || has_invisible_ancestor(elem.path(), &invisible_paths) {
            continue;
        }
        let rect = RectSnapshot::from_bounds(elem.bounds());
        if rect.width <= 0.5 || rect.height <= 0.5 {
            continue;
        }
        let norm = normalize_path(elem.path());
        let label = norm.last().map(String::as_str).unwrap_or("<elem>");
        check_descendant("element", label, &norm, rect);
    }

    for text_snap in texts(window) {
        if !text_snap.visible()
            || text_snap.is_alternative()
            || text_snap.text().trim().is_empty()
            || has_invisible_ancestor(text_snap.path(), &invisible_paths)
        {
            continue;
        }
        let mut rect = RectSnapshot::from_bounds(text_snap.bounds());
        if rect.width <= 0.5 || rect.height <= 0.5 {
            continue;
        }
        // `gpui-base` `InlineFlow` aligns the last visible glyph of a right-aligned wrapped line
        // flush with the container edge, letting trailing ASCII spaces hang past the right edge
        // while `TextSnapshot::bounds` still spans the full shaped advance width.
        let raw_text = text_snap.text();
        let trailing_spaces = raw_text.len() - raw_text.trim_end_matches(' ').len();
        if trailing_spaces > 0 {
            let total_chars = raw_text.chars().count();
            if total_chars > trailing_spaces {
                let hanging = ((trailing_spaces as f32 / total_chars as f32) * rect.width)
                    .min(rect.height * 0.6 * trailing_spaces as f32);
                rect.width = round_px((rect.width - hanging).max(0.0));
            }
        }
        let norm = normalize_path(text_snap.path());
        check_descendant("text", raw_text, &norm, rect);
    }
}

/// Assert that every target element in `ids` is visible, has non-collapsed geometry,
/// fits inside the viewport, and is not clipped by any non-scrolling observed ancestor.
#[track_caller]
pub fn assert_visible_not_clipped(window: &Window, ids: &[&str]) {
    let viewport = RectSnapshot::from_viewport(window);
    let all = snapshots(window);
    let mut bounds_by_path: HashMap<Vec<ElementId>, RectSnapshot> =
        HashMap::with_capacity(all.len());
    for entry in &all {
        bounds_by_path.insert(
            entry.path().to_vec(),
            RectSnapshot::from_bounds(entry.bounds()),
        );
    }

    for &id in ids {
        let snap = window.find(SharedString::from(id.to_owned()));
        let rect = RectSnapshot::from_bounds(snap.bounds());
        assert!(
            snap.visible(),
            "element {id:?} (path {:?}, bounds {rect:?}) is not visible (hidden or completely clipped)",
            snap.path()
        );
        assert!(
            rect.width >= 1.0 && rect.height >= 1.0,
            "element {id:?} (path {:?}) collapsed to {rect:?}",
            snap.path()
        );
        assert!(
            viewport.contains_rect(rect, 0.75),
            "element {id:?} (path {:?}) bounds {rect:?} clipped by viewport {viewport:?}",
            snap.path()
        );

        let path = snap.path();
        let norm = normalize_path(path);
        // Floating overlays/menus can position relative to the window via `deferred`/`absolute`.
        if paint_layer(&norm).is_none() && path.len() > 1 {
            for ancestor_len in 1..path.len() {
                if norm[ancestor_len..]
                    .iter()
                    .any(|seg| is_scroll_container_id(seg))
                    || is_scroll_container_id(&norm[ancestor_len - 1])
                {
                    continue;
                }
                if let Some(&ancestor_rect) = bounds_by_path.get(&path[..ancestor_len]) {
                    assert!(
                        ancestor_rect.contains_rect(rect, 1.0),
                        "element {id:?} ({rect:?}) overflows observed ancestor {:?} ({ancestor_rect:?})",
                        &norm[..ancestor_len]
                    );
                }
            }
        }
    }
}

/// Assert that `child_ids` inside `container_id` are all visible and fully enclosed
/// within `container_id`'s bounds without overflowing/clipping.
#[track_caller]
pub fn assert_children_not_clipped(window: &mut Window, container_id: &str, child_ids: &[&str]) {
    let container = RectSnapshot::from_bounds(
        window
            .find(SharedString::from(container_id.to_owned()))
            .bounds(),
    );
    let scope = window.within(SharedString::from(container_id.to_owned()));
    for &child_id in child_ids {
        let snap = scope.find(SharedString::from(child_id.to_owned()));
        let rect = RectSnapshot::from_bounds(snap.bounds());
        assert!(
            snap.visible(),
            "scoped child {child_id:?} in {container_id:?} is not visible ({rect:?})"
        );
        assert!(
            rect.width >= 1.0 && rect.height >= 1.0,
            "scoped child {child_id:?} in {container_id:?} collapsed ({rect:?})"
        );
        assert!(
            container.contains_rect(rect, 1.0),
            "scoped child {child_id:?} ({rect:?}) is clipped by container {container_id:?} ({container:?})"
        );
    }
}

#[test]
fn only_the_dock_popup_path_identifies_a_dock_overlay() {
    let generic = ["popup-menu", "row"].map(str::to_owned);
    assert_eq!(paint_layer(&generic), None);

    let dock = ["dock-group-example-context-menu", "popup-menu", "row"].map(str::to_owned);
    assert_eq!(paint_layer(&dock), Some("dock-group-example-context-menu"));

    let submenu = [
        "dock-group-example-context-menu",
        "dock-move-to-menu",
        "dock-move-to-items",
    ]
    .map(str::to_owned);
    assert_eq!(paint_layer(&submenu), Some("dock-move-to-menu"));
}
