//! Headless text-field utilities: textarea autosize calculation, input masking, and UTF-16 IME guards.

use std::ops::Range;

use gpui_kit::{App, ElementId, Entity, EntityInputHandler as _, Pixels, Window, px};

pub use gpui_kit::base::input::{
    InputBaseState, InputModeKind, InputState, MaskPattern, TextareaState,
};

/// Returns `true` while an uncommitted CJK or dead-key IME preedit composition is active in `state`.
///
/// Call this inside `Enter` / shortcut key handlers so pressing `Enter` to confirm an IME
/// candidate never submits a prompt, search query, or dialog form prematurely.
pub fn is_ime_composing<M: InputModeKind>(state: &Entity<InputBaseState<M>>, cx: &App) -> bool {
    state.read(cx).is_composing()
}

/// Returns the active UTF-16 `marked_text_range()` of `state` during IME composition, or `None`
/// when no composition preedit is active.
pub fn ime_marked_utf16_range<M: InputModeKind>(
    state: &Entity<InputBaseState<M>>,
    window: &mut Window,
    cx: &mut App,
) -> Option<Range<usize>> {
    state.update(cx, |editor, cx| editor.marked_text_range(window, cx))
}

/// Headless Angular CDK-style autosize measurement helper for multi-line textareas.
///
/// Computes clamped row counts and target pixel heights from `min_rows`, `max_rows`, and
/// `line_height`, and synchronizes [`TextareaState::set_auto_grow`] without duplicate notify loops.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CdkTextareaAutosize {
    min_rows: usize,
    max_rows: Option<usize>,
    enabled: bool,
    line_height: Option<Pixels>,
    vertical_padding: Pixels,
    max_cols_per_line: Option<usize>,
}

impl Default for CdkTextareaAutosize {
    fn default() -> Self {
        Self {
            min_rows: 1,
            max_rows: None,
            enabled: true,
            line_height: None,
            vertical_padding: px(0.),
            max_cols_per_line: None,
        }
    }
}

impl CdkTextareaAutosize {
    /// Creates an autosize configuration clamped between `min_rows` and `max_rows`.
    pub fn new(min_rows: usize, max_rows: usize) -> Self {
        let min = min_rows.max(1);
        Self {
            min_rows: min,
            max_rows: Some(max_rows.max(min)),
            ..Self::default()
        }
    }

    /// Creates an autosize configuration with a minimum row count and no upper bound.
    pub fn unbounded(min_rows: usize) -> Self {
        Self {
            min_rows: min_rows.max(1),
            max_rows: None,
            ..Self::default()
        }
    }

    /// Sets the minimum visible row count (clamped to at least `1`).
    pub fn min_rows(mut self, min_rows: usize) -> Self {
        self.min_rows = min_rows.max(1);
        if let Some(max) = self.max_rows {
            self.max_rows = Some(max.max(self.min_rows));
        }
        self
    }

    /// Sets the maximum visible row count (clamped to at least `min_rows`).
    pub fn max_rows(mut self, max_rows: usize) -> Self {
        self.max_rows = Some(max_rows.max(self.min_rows));
        self
    }

    /// Removes the upper row cap so the textarea grows indefinitely.
    pub fn clear_max_rows(mut self) -> Self {
        self.max_rows = None;
        self
    }

    /// Enables or disables automatic row growth. When disabled, [`Self::measure_rows`] yields `min_rows`.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Supplies an explicit line height used when measuring pixel heights.
    pub fn line_height(mut self, line_height: Pixels) -> Self {
        self.line_height = Some(line_height.max(px(1.)));
        self
    }

    /// Supplies combined vertical padding added on top of `rows * line_height`.
    pub fn vertical_padding(mut self, padding: Pixels) -> Self {
        self.vertical_padding = padding.max(px(0.));
        self
    }

    /// Configures an optional soft-wrap column capacity for pure string row estimation.
    pub fn max_cols_per_line(mut self, cols: usize) -> Self {
        self.max_cols_per_line = (cols > 0).then_some(cols);
        self
    }

    /// Returns `(min_rows, max_rows)` with `1 <= min_rows <= max_rows`.
    pub fn clamped_bounds(&self) -> (usize, usize) {
        let min = self.min_rows.max(1);
        let max = self.max_rows.unwrap_or(usize::MAX).max(min);
        (min, max)
    }

    /// Estimates the clamped number of display rows required by `text`.
    pub fn measure_rows(&self, text: &str) -> usize {
        let (min, max) = self.clamped_bounds();
        if !self.enabled {
            return min;
        }
        let raw_rows = if text.is_empty() {
            1
        } else {
            text.split('\n')
                .map(|line| {
                    let clean = line.strip_suffix('\r').unwrap_or(line);
                    match self.max_cols_per_line {
                        Some(cols) if cols > 0 => clean.chars().count().div_ceil(cols).max(1),
                        _ => 1,
                    }
                })
                .sum::<usize>()
        };
        raw_rows.clamp(min, max)
    }

    /// Computes the total pixel height for `text` using configured or `fallback_line_height`.
    pub fn measure_height(&self, text: &str, fallback_line_height: Pixels) -> Pixels {
        let rows = self.measure_rows(text);
        let line_h = self.line_height.unwrap_or(fallback_line_height).max(px(1.));
        line_h * rows as f32 + self.vertical_padding
    }

    /// Computes the target pixel height for a live [`TextareaState`] using its measured layout
    /// line height when available, falling back to `fallback_line_height` on frame 1.
    pub fn measure_state_height(
        &self,
        state: &Entity<TextareaState>,
        fallback_line_height: Pixels,
        cx: &App,
    ) -> Pixels {
        let guard = state.read(cx);
        let line_h = self
            .line_height
            .or_else(|| guard.line_height())
            .unwrap_or(fallback_line_height)
            .max(px(1.));
        let rows = self.measure_rows(guard.value().as_str());
        line_h * rows as f32 + self.vertical_padding
    }

    /// Applies `set_auto_grow` onto `state` unconditionally when enabled.
    pub fn apply_to_state(&self, state: &Entity<TextareaState>, cx: &mut App) {
        if !self.enabled {
            return;
        }
        let (min, max) = self.clamped_bounds();
        state.update(cx, |s, cx| s.set_auto_grow(min, max, cx));
    }

    /// Synchronizes `set_auto_grow` onto `state` during render only when bounds change, preventing
    /// redundant `cx.notify()` invalidation loops.
    pub fn sync_state(
        &self,
        state: &Entity<TextareaState>,
        window: &mut Window,
        cx: &mut App,
        guard_id: impl Into<ElementId>,
    ) {
        let guard =
            window.use_keyed_state((guard_id.into(), "cdk-textarea-autosize"), cx, |_, _| {
                None::<(bool, usize, usize)>
            });
        let (min, max) = self.clamped_bounds();
        let next = (self.enabled, min, max);
        if *guard.read(cx) != Some(next) {
            guard.update(cx, |slot, _| *slot = Some(next));
            if self.enabled {
                state.update(cx, |s, cx| s.set_auto_grow(min, max, cx));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::base::TestSupportExt as _;
    use gpui_kit::base::input::{Input, Textarea};
    use gpui_kit::test::{TestInput, TestWindowExt};
    use gpui_kit::{
        AppContext, Bounds, Context, ElementInputHandler, Focusable as _, InteractiveElement as _,
        IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, div, size,
    };

    const LINE_H_TEST: Pixels = px(20.);
    const PAD_Y_TEST: Pixels = px(12.);

    #[test]
    fn autosize_calculates_min_max_wrapped_rows_and_height() {
        let auto = CdkTextareaAutosize::new(2, 4)
            .line_height(LINE_H_TEST)
            .vertical_padding(PAD_Y_TEST)
            .max_cols_per_line(10);

        assert_eq!(auto.clamped_bounds(), (2, 4));
        assert_eq!(auto.measure_rows(""), 2);
        assert_eq!(auto.measure_rows("hello"), 2);
        assert_eq!(auto.measure_rows("a\nb\nc"), 3);
        assert_eq!(auto.measure_rows("a\nb\nc\nd\ne"), 4);
        // 25 chars at 10 cols/line wraps to 3 rows -> height = 3 * 20 + 12 = 72.
        assert_eq!(auto.measure_rows("1234567890123456789012345"), 3);
        assert_eq!(
            auto.measure_height("1234567890123456789012345", px(16.)),
            px(72.)
        );

        let disabled = auto.enabled(false);
        assert_eq!(disabled.measure_rows("1\n2\n3\n4\n5"), 2);
    }

    #[test]
    fn mask_pattern_formats_and_validates() {
        let phone = MaskPattern::new("(999)999-9999");
        assert_eq!(phone.placeholder().as_deref(), Some("(___)___-____"));
        assert!(!phone.is_none());
        assert_eq!(phone.mask("4155551234").as_str(), "(415)555-1234");
    }

    #[gpui_kit::test]
    fn ime_utilities_and_autosize_sync_work_with_gpui_inputs(cx: &mut TestAppContext) {
        struct EditorHarness {
            input: Entity<InputState>,
            textarea: Entity<TextareaState>,
        }
        impl Render for EditorHarness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                CdkTextareaAutosize::new(2, 5).sync_state(&self.textarea, window, cx, "notes");
                div()
                    .p_2()
                    .child(
                        div()
                            .id("cdk-input-wrap")
                            .test_support()
                            .child(Input::new(&self.input)),
                    )
                    .child(
                        div()
                            .id("cdk-ta-wrap")
                            .test_support()
                            .child(Textarea::new(&self.textarea)),
                    )
            }
        }

        cx.update(gpui_kit::init);
        let (window, entity) = crate::test_support::open_test_window(
            cx,
            Some(size(px(320.), px(240.))),
            |window, cx| {
                let input = cx.new(|cx| InputState::new(window, cx));
                let textarea = cx
                    .new(|cx| TextareaState::new(window, cx).default_value("line1\nline2\nline3"));
                cx.new(|_| EditorHarness { input, textarea })
            },
        );
        let (input, textarea) = cx.read(|cx| {
            let view = entity.read(cx);
            (view.input.clone(), view.textarea.clone())
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let h = CdkTextareaAutosize::new(2, 5).measure_state_height(&textarea, px(20.), cx);
            assert!(h >= px(54.));

            let handle = input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
            window.render_frame(cx);
            assert!(!is_ime_composing(&input, cx));
            assert_eq!(ime_marked_utf16_range(&input, window, cx), None);

            TestInput::new(
                ElementInputHandler::new(Bounds::default(), input.clone()),
                window,
            )
            .compose_text(None, "nihao", None, cx);
            window.render_frame(cx);
            assert!(is_ime_composing(&input, cx));
            assert_eq!(ime_marked_utf16_range(&input, window, cx), Some(0..5));

            TestInput::new(
                ElementInputHandler::new(Bounds::default(), input.clone()),
                window,
            )
            .commit_text("你好", cx);
            window.render_frame(cx);
            assert!(!is_ime_composing(&input, cx));
            assert_eq!(ime_marked_utf16_range(&input, window, cx), None);
            assert_eq!(input.read(cx).value().as_str(), "你好");
        })
        .unwrap();
    }
}
