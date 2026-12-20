use std::time::Instant;

use gpui_kit::{App, Keystroke, Window};

use crate::motion;

/// Outcome of feeding a keyboard event into [`TypeaheadBuffer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeaheadOutcome {
    /// Key was not a typeahead candidate (modifier held, non-printable, or leading Space).
    NotHandled,
    /// Printable sequence matched the item at this index.
    Match(usize),
    /// Printable key (or mid-query Space) was absorbed by typeahead, without matching any item.
    NoMatch,
}

/// Returns `true` when window focus currently sits inside an editable `Input` key context.
pub fn is_editable_context(window: &Window) -> bool {
    window
        .context_stack()
        .iter()
        .any(|ctx| ctx.contains("Input"))
}

/// React-Aria / Ariakit-parity keyboard typeahead buffer with a `500 ms` inactivity reset,
/// non-empty Space capture, repeated-character cycling, and disabled/header skipping.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypeaheadBuffer {
    buffer: String,
    last_key_at: Option<Instant>,
}

impl TypeaheadBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Current accumulated lowercase prefix buffer.
    pub fn buffer(&self) -> &str {
        &self.buffer
    }

    /// Returns `true` when the buffer holds characters that have not expired at `now`.
    pub fn is_active(&self, now: Instant) -> bool {
        !self.buffer.is_empty() && !self.is_expired(now)
    }

    /// Clears the accumulated query and timestamp.
    pub fn reset(&mut self) {
        self.buffer.clear();
        self.last_key_at = None;
    }

    fn is_expired(&self, now: Instant) -> bool {
        let timeout = motion::dur_typeahead_reset();
        self.last_key_at
            .is_none_or(|prev| now.saturating_duration_since(prev) > timeout)
    }

    /// Processes `keystroke` against `items` (`None` = disabled/header/separator, `Some(label)` =
    /// interactive candidate), honoring `is_editable_context(window)` and GPUI's virtual clock.
    pub fn handle_key_in_window<'a, I>(
        &mut self,
        keystroke: &Keystroke,
        current: Option<usize>,
        items: I,
        window: &Window,
        cx: &App,
    ) -> TypeaheadOutcome
    where
        I: IntoIterator<Item = Option<&'a str>>,
    {
        if is_editable_context(window) {
            return TypeaheadOutcome::NotHandled;
        }
        self.handle_key(keystroke, current, items, cx.background_executor().now())
    }

    /// Processes `keystroke` against `items` at timestamp `now`.
    pub fn handle_key<'a, I>(
        &mut self,
        keystroke: &Keystroke,
        current: Option<usize>,
        items: I,
        now: Instant,
    ) -> TypeaheadOutcome
    where
        I: IntoIterator<Item = Option<&'a str>>,
    {
        if keystroke.modifiers.control
            || keystroke.modifiers.alt
            || keystroke.modifiers.platform
            || keystroke.modifiers.function
        {
            return TypeaheadOutcome::NotHandled;
        }

        let is_space = keystroke.key == "space"
            || keystroke.key == " "
            || keystroke.key_char.as_deref() == Some(" ");

        let ch = if is_space {
            if self.is_active(now) {
                ' '
            } else {
                self.reset();
                return TypeaheadOutcome::NotHandled;
            }
        } else if let Some(printable) = extract_printable_char(keystroke) {
            if self.is_expired(now) {
                self.buffer.clear();
            }
            printable
        } else {
            return TypeaheadOutcome::NotHandled;
        };

        for lower in ch.to_lowercase() {
            self.buffer.push(lower);
        }
        self.last_key_at = Some(now);

        match find_typeahead_match(&self.buffer, current, items) {
            Some(ix) => TypeaheadOutcome::Match(ix),
            None => TypeaheadOutcome::NoMatch,
        }
    }
}

fn extract_printable_char(keystroke: &Keystroke) -> Option<char> {
    if let Some(ref kc) = keystroke.key_char {
        let mut chars = kc.chars();
        if let (Some(ch), None) = (chars.next(), chars.next())
            && !ch.is_control()
        {
            return Some(ch);
        }
    }
    let mut chars = keystroke.key.chars();
    if let (Some(ch), None) = (chars.next(), chars.next())
        && !ch.is_control()
    {
        return Some(ch);
    }
    None
}

fn find_typeahead_match<'a, I>(query: &str, current: Option<usize>, items: I) -> Option<usize>
where
    I: IntoIterator<Item = Option<&'a str>>,
{
    let candidates: Vec<Option<String>> = items
        .into_iter()
        .map(|opt| opt.map(|label| label.trim_start().to_lowercase()))
        .collect();
    let n = candidates.len();
    if n == 0 || query.is_empty() {
        return None;
    }

    let mut query_chars = query.chars();
    let first_char = query_chars.next()?;
    let char_count = 1 + query_chars.clone().count();
    let all_same = char_count > 1 && query_chars.all(|c| c == first_char);

    let mut single_buf = [0u8; 4];
    let effective_query: &str = if all_same {
        first_char.encode_utf8(&mut single_buf)
    } else {
        query
    };

    let start_pos = if char_count == 1 || all_same {
        current.map_or(0, |pos| (pos + 1) % n)
    } else {
        current.map_or(0, |pos| pos.min(n - 1))
    };

    for offset in 0..n {
        let ix = (start_pos + offset) % n;
        if let Some(norm) = &candidates[ix]
            && norm.starts_with(effective_query)
        {
            return Some(ix);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui_kit::Modifiers;

    use super::*;

    fn key(k: &str) -> Keystroke {
        Keystroke {
            modifiers: Modifiers::default(),
            key: k.to_owned(),
            key_char: (k.chars().count() == 1).then(|| k.to_owned()),
        }
    }

    fn space_key() -> Keystroke {
        Keystroke {
            modifiers: Modifiers::default(),
            key: "space".to_owned(),
            key_char: Some(" ".to_owned()),
        }
    }

    #[test]
    fn typeahead_buffer_handles_cycle_prefix_space_expiry_and_disabled() {
        let mut ta = TypeaheadBuffer::new();
        let items = [
            Some("  Alpha"),
            None,
            Some("Add To Queue"),
            Some("Add Track"),
            Some("Beta"),
        ];
        let t0 = Instant::now();

        // Leading Space when empty/expired is NOT captured (lets button/select open normally).
        assert_eq!(
            ta.handle_key(&space_key(), Some(0), items, t0),
            TypeaheadOutcome::NotHandled
        );

        // Fresh single char advances from current=Some(0) -> Match(2) ("Add To Queue").
        assert_eq!(
            ta.handle_key(&key("a"), Some(0), items, t0),
            TypeaheadOutcome::Match(2)
        );
        // Repeated-char cycling ("aa") advances from 2 -> 3 ("Add Track") -> wraps to 0 ("Alpha").
        let t1 = t0 + Duration::from_millis(120);
        assert_eq!(
            ta.handle_key(&key("a"), Some(2), items, t1),
            TypeaheadOutcome::Match(3)
        );
        let t2 = t1 + Duration::from_millis(120);
        assert_eq!(
            ta.handle_key(&key("a"), Some(3), items, t2),
            TypeaheadOutcome::Match(0)
        );

        // Wait past 500 ms reset window; multi-char + Space search "add to" skips disabled index 1.
        let t3 = t2 + Duration::from_millis(550);
        assert_eq!(
            ta.handle_key(&key("a"), None, items, t3),
            TypeaheadOutcome::Match(0)
        );
        assert_eq!(
            ta.handle_key(&key("d"), Some(0), items, t3 + Duration::from_millis(50)),
            TypeaheadOutcome::Match(2)
        );
        assert_eq!(
            ta.handle_key(&key("d"), Some(2), items, t3 + Duration::from_millis(100)),
            TypeaheadOutcome::Match(2)
        );
        assert_eq!(
            ta.handle_key(
                &space_key(),
                Some(2),
                items,
                t3 + Duration::from_millis(150)
            ),
            TypeaheadOutcome::Match(2)
        );
        assert_eq!(
            ta.handle_key(&key("t"), Some(2), items, t3 + Duration::from_millis(200)),
            TypeaheadOutcome::Match(2)
        );
        assert_eq!(
            ta.handle_key(&key("r"), Some(2), items, t3 + Duration::from_millis(250)),
            TypeaheadOutcome::Match(3)
        );

        // Modifier-held keys are ignored without mutating buffer.
        let mut ctrl_a = key("a");
        ctrl_a.modifiers.control = true;
        assert_eq!(
            ta.handle_key(&ctrl_a, Some(3), items, t3 + Duration::from_millis(300)),
            TypeaheadOutcome::NotHandled
        );
    }
}
