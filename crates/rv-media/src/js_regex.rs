//! ECMAScript non-Unicode RegExp and GetSubstitution over UTF-16 code units.
//!
//! Match continuations and backtracking live on the heap, including repetitions.
//! Lookarounds are atomic and run their own continuation in the specified direction.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

/// Matcher steps one batch request may spend across every value and rule it evaluates.
pub(crate) const BATCH_MAX_STEPS: u64 = 400_000_000;
/// Wall-clock ceiling of one batch request, checked every [`DEADLINE_CHECK_INTERVAL`] steps.
pub(crate) const BATCH_DEADLINE: Duration = Duration::from_secs(30);
const DEADLINE_CHECK_INTERVAL: u64 = 4096;
pub(crate) const STEP_LIMIT_ERROR: &str = "Find/Replace exceeded its work limit";
pub(crate) const DEADLINE_ERROR: &str = "Find/Replace exceeded its time limit";
pub(crate) const CANCELLED_ERROR: &str = "Find/Replace was cancelled";

#[derive(Clone, Copy)]
struct Flags {
    ignore_case: bool,
    multiline: bool,
    dot_all: bool,
}

enum Expr {
    Sequence(Vec<Expr>),
    Alternative(Vec<Expr>),
    Unit(u16, bool),
    Class(Box<[u64; 1024]>, bool, bool),
    Dot(bool),
    Start(bool),
    End(bool),
    Boundary(bool),
    Capture(usize, Box<Expr>),
    Backref(usize, bool),
    NamedBackref(String, bool),
    Look(Box<Expr>, bool, bool),
    Repeat {
        atom: Box<Expr>,
        min: usize,
        max: usize,
        lazy: bool,
        captures: Range<usize>,
    },
}

/// Non-u Canonicalize deliberately does not use Unicode simple case folding.
pub(crate) fn canonicalize(unit: u16) -> u16 {
    if unit < 128 {
        return if (b'a' as u16..=b'z' as u16).contains(&unit) {
            unit - 32
        } else {
            unit
        };
    }
    let Some(ch) = char::from_u32(u32::from(unit)) else {
        return unit;
    };
    let mut upper = ch.to_uppercase();
    let Some(first) = upper.next().map(u32::from) else {
        return unit;
    };
    if upper.next().is_some() || !(128..=0xffff).contains(&first) {
        unit
    } else {
        first as u16
    }
}

// Unicode 17/18 additions to the locked regex crate's Unicode 16 identifier tables.
// Verified against Node v26.13.1 / ICU 79.1 for every code point.
const EXTRA_ID_START: &[(u32, u32)] = &[
    (0x558, 0x558),
    (0x58b, 0x58c),
    (0x88f, 0x88f),
    (0xc5c, 0xc5c),
    (0xcdc, 0xcdc),
    (0x208f, 0x208f),
    (0x209d, 0x209f),
    (0xa7ce, 0xa7cf),
    (0xa7d2, 0xa7d2),
    (0xa7d4, 0xa7d4),
    (0xa7dd, 0xa7dd),
    (0xa7e2, 0xa7e2),
    (0xa7f1, 0xa7f1),
    (0xab6c, 0xab6d),
    (0x107bb, 0x107bf),
    (0x10940, 0x10959),
    (0x10ec5, 0x10ec7),
    (0x10ed9, 0x10eee),
    (0x11b0a, 0x11b0a),
    (0x11db0, 0x11ddb),
    (0x11df1, 0x11df1),
    (0x1246f, 0x1246f),
    (0x12475, 0x1247f),
    (0x12550, 0x12686),
    (0x16ea0, 0x16eb8),
    (0x16ebb, 0x16ed3),
    (0x16ff2, 0x16ff6),
    (0x187f8, 0x187ff),
    (0x18cd6, 0x18cda),
    (0x18d09, 0x18d20),
    (0x18d80, 0x18df2),
    (0x18e00, 0x19191),
    (0x191a0, 0x191d2),
    (0x1b123, 0x1b128),
    (0x1b168, 0x1b168),
    (0x1d6a6, 0x1d6a6),
    (0x1df1f, 0x1df24),
    (0x1df2b, 0x1df81),
    (0x1df90, 0x1df96),
    (0x1dfcd, 0x1dfff),
    (0x1e6c0, 0x1e6de),
    (0x1e6e0, 0x1e6e2),
    (0x1e6e4, 0x1e6e5),
    (0x1e6e7, 0x1e6ed),
    (0x1e6f0, 0x1e6f4),
    (0x1e6fe, 0x1e6ff),
    (0x2b73a, 0x2b73f),
    (0x2b81e, 0x2b81e),
    (0x2cea2, 0x2cead),
    (0x323b0, 0x33479),
    (0x3d000, 0x3fc3f),
];
const EXTRA_ID_CONT: &[(u32, u32)] = &[
    (0x5c8, 0x5c9),
    (0xb53, 0xb54),
    (0x1acf, 0x1af0),
    (0x10ecb, 0x10ecf),
    (0x10ef0, 0x10efb),
    (0x11b60, 0x11b67),
    (0x11de0, 0x11de9),
    (0x11df0, 0x11df0),
    (0x1d127, 0x1d128),
    (0x1d250, 0x1d252),
    (0x1d25b, 0x1d25c),
    (0x1d25f, 0x1d25f),
    (0x1d280, 0x1d281),
    (0x1e6e3, 0x1e6e3),
    (0x1e6e6, 0x1e6e6),
    (0x1e6ee, 0x1e6ef),
    (0x1e6f5, 0x1e6f5),
];

pub(crate) fn identifier_character(ch: char, first: bool) -> bool {
    let cp = u32::from(ch);
    let in_ranges = |rs: &[(u32, u32)]| rs.iter().any(|&(lo, hi)| (lo..=hi).contains(&cp));
    if ch == '$'
        || ch == '_'
        || in_ranges(EXTRA_ID_START)
        || (!first && (matches!(ch, '\u{200c}' | '\u{200d}') || in_ranges(EXTRA_ID_CONT)))
    {
        return true;
    }
    static START: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\A\p{ID_Start}\z").expect("valid Unicode class"));
    static CONTINUE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\A\p{ID_Continue}\z").expect("valid Unicode class"));
    let property = if first { &*START } else { &*CONTINUE };
    property.is_match(ch.encode_utf8(&mut [0; 4]))
}

fn line_terminator(unit: u16) -> bool {
    matches!(unit, 0x0a | 0x0d | 0x2028 | 0x2029)
}

#[inline]
fn has_js_line_terminator(s: &str) -> bool {
    if s.is_ascii() {
        s.as_bytes().iter().any(|&b| b == b'\n' || b == b'\r')
    } else {
        s.chars()
            .any(|c| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
    }
}

fn word(unit: u16) -> bool {
    matches!(unit, 0x30..=0x39 | 0x41..=0x5a | 0x5f | 0x61..=0x7a)
}

fn space(unit: u16) -> bool {
    matches!(unit, 0x09..=0x0d | 0x20 | 0xa0 | 0x1680 | 0x2000..=0x200a
        | 0x2028 | 0x2029 | 0x202f | 0x205f | 0x3000 | 0xfeff)
}

fn set_bit(bits: &mut [u64; 1024], unit: u16) {
    bits[usize::from(unit >> 6)] |= 1 << (unit & 63);
}

fn has_bit(bits: &[u64; 1024], unit: u16) -> bool {
    bits[usize::from(unit >> 6)] & (1 << (unit & 63)) != 0
}

struct Parser {
    source: Vec<u16>,
    pos: usize,
    captures: usize,
    total_captures: usize,
    has_names: bool,
    names: BTreeMap<String, Vec<usize>>,
    references: Vec<String>,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> Option<u16> {
        self.source.get(self.pos).copied()
    }

    fn eat(&mut self, ch: u8) -> bool {
        if self.peek() == Some(u16::from(ch)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn error(&self, message: &str) -> String {
        format!(
            "Invalid regular expression at UTF-16 offset {}: {message}",
            self.pos
        )
    }

    fn disjunction(&mut self, flags: Flags) -> Result<(Expr, BTreeSet<String>), String> {
        self.depth += 1;
        // Bound parser/lookaround nesting before it can exhaust the native stack.
        if self.depth > 128 {
            return Err(self.error("pattern nesting is too deep"));
        }
        let mut alternatives = Vec::new();
        let mut names = BTreeSet::new();
        loop {
            let (alternative, alternative_names) = self.alternative(flags)?;
            alternatives.push(alternative);
            names.extend(alternative_names);
            if !self.eat(b'|') {
                break;
            }
        }
        self.depth -= 1;
        let expr = match <[Expr; 1]>::try_from(alternatives) {
            Ok([single]) => single,
            Err(alternatives) => Expr::Alternative(alternatives),
        };
        Ok((expr, names))
    }

    fn alternative(&mut self, flags: Flags) -> Result<(Expr, BTreeSet<String>), String> {
        let mut sequence = Vec::new();
        let mut seq_names = BTreeSet::new();
        while self.peek().is_some_and(|ch| ch != 0x29 && ch != 0x7c) {
            let capture_start = self.captures + 1;
            let (mut atom, repeatable, names) = self.atom(flags)?;
            for name in names {
                if !seq_names.insert(name) {
                    return Err(self.error("duplicate capture group name"));
                }
            }
            if let Some((min, max, lazy)) = self.quantifier()? {
                if !repeatable {
                    return Err(self.error("nothing to repeat"));
                }
                atom = Expr::Repeat {
                    atom: Box::new(atom),
                    min,
                    max,
                    lazy,
                    captures: capture_start..self.captures + 1,
                };
            }
            sequence.push(atom);
        }
        Ok((Expr::Sequence(sequence), seq_names))
    }

    fn atom(&mut self, flags: Flags) -> Result<(Expr, bool, BTreeSet<String>), String> {
        let mut names = BTreeSet::new();
        let ch = self
            .peek()
            .ok_or_else(|| self.error("unexpected end of pattern"))?;
        self.pos += 1;
        let atom = match ch {
            0x2a | 0x2b | 0x3f => return Err(self.error("nothing to repeat")),
            0x7b => {
                self.pos -= 1;
                if self.quantifier()?.is_some() {
                    return Err(self.error("nothing to repeat"));
                }
                self.pos += 1;
                Expr::Unit(ch, flags.ignore_case)
            }
            0x5e => return Ok((Expr::Start(flags.multiline), false, names)),
            0x24 => return Ok((Expr::End(flags.multiline), false, names)),
            0x2e => Expr::Dot(flags.dot_all),
            0x5b => self.class(flags)?,
            0x5c => {
                if self.eat(b'b') {
                    return Ok((Expr::Boundary(true), false, names));
                }
                if self.eat(b'B') {
                    return Ok((Expr::Boundary(false), false, names));
                }
                if self
                    .peek()
                    .is_some_and(|unit| (0x31..=0x39).contains(&unit))
                {
                    let start = self.pos;
                    let n = self.decimal();
                    if n <= self.total_captures {
                        return Ok((Expr::Backref(n, flags.ignore_case), true, names));
                    }
                    self.pos = start;
                }
                if self.has_names && self.eat(b'k') {
                    if !self.eat(b'<') {
                        return Err(self.error("invalid named reference"));
                    }
                    let name = self.group_name()?;
                    self.references.push(name.clone());
                    return Ok((Expr::NamedBackref(name, flags.ignore_case), true, names));
                }
                match self.escape(false)? {
                    ClassAtom::Unit(unit) => Expr::Unit(unit, flags.ignore_case),
                    ClassAtom::Set(kind) => self.class_from_atom(kind, flags.ignore_case),
                }
            }
            0x28 => {
                let mut inner_flags = flags;
                let mut capture = None;
                let mut group_name = None;
                let mut look = None;
                if self.eat(b'?') {
                    if self.eat(b':') {
                        // Noncapturing group.
                    } else if self.eat(b'=') {
                        look = Some((true, false));
                    } else if self.eat(b'!') {
                        look = Some((false, false));
                    } else if self.eat(b'<') {
                        if self.eat(b'=') {
                            look = Some((true, true));
                        } else if self.eat(b'!') {
                            look = Some((false, true));
                        } else {
                            let name = self.group_name()?;
                            self.captures += 1;
                            capture = Some(self.captures);
                            self.names
                                .entry(name.clone())
                                .or_default()
                                .push(self.captures);
                            group_name = Some(name);
                        }
                    } else {
                        inner_flags = self.modifiers(flags)?;
                    }
                } else {
                    self.captures += 1;
                    capture = Some(self.captures);
                }
                let (inner, inner_names) = self.disjunction(inner_flags)?;
                names = inner_names;
                if let Some(name) = group_name
                    && !names.insert(name)
                {
                    return Err(self.error("duplicate capture group name"));
                }
                let inner = Box::new(inner);
                if !self.eat(b')') {
                    return Err(self.error("unterminated group"));
                }
                if let Some((positive, backward)) = look {
                    return Ok((Expr::Look(inner, positive, backward), !backward, names));
                }
                if let Some(index) = capture {
                    Expr::Capture(index, inner)
                } else {
                    *inner
                }
            }
            _ => Expr::Unit(ch, flags.ignore_case),
        };
        Ok((atom, true, names))
    }

    fn modifiers(&mut self, mut flags: Flags) -> Result<Flags, String> {
        let mut seen = 0;
        let mut enabling = true;
        loop {
            let (bit, target) = match self.peek() {
                Some(0x69) => (1, &mut flags.ignore_case),
                Some(0x6d) => (2, &mut flags.multiline),
                Some(0x73) => (4, &mut flags.dot_all),
                Some(0x2d) if enabling => {
                    enabling = false;
                    self.pos += 1;
                    continue;
                }
                Some(0x3a) if seen != 0 => {
                    self.pos += 1;
                    return Ok(flags);
                }
                _ => return Err(self.error("invalid group modifiers")),
            };
            if seen & bit != 0 {
                return Err(self.error("repeated group modifier"));
            }
            seen |= bit;
            *target = enabling;
            self.pos += 1;
        }
    }

    fn group_name(&mut self) -> Result<String, String> {
        let mut units = Vec::new();
        while let Some(next) = self.peek().filter(|&ch| ch != 0x3e) {
            if self.eat(b'\\') {
                if !self.eat(b'u') {
                    return Err(self.error("invalid capture group name escape"));
                }
                if self.eat(b'{') {
                    let mut cp = 0u32;
                    let start = self.pos;
                    while let Some(digit) = self.peek().and_then(hex) {
                        cp = cp.saturating_mul(16).saturating_add(u32::from(digit));
                        self.pos += 1;
                    }
                    if self.pos == start || !self.eat(b'}') {
                        return Err(self.error("invalid capture group name escape"));
                    }
                    let ch = char::from_u32(cp)
                        .ok_or_else(|| self.error("invalid capture group name code point"))?;
                    units.extend(ch.encode_utf16(&mut [0; 2]).iter().copied());
                } else {
                    let unit = self
                        .hex_escape(4)
                        .ok_or_else(|| self.error("invalid capture group name escape"))?;
                    units.push(unit);
                }
            } else {
                units.push(next);
                self.pos += 1;
            }
        }
        if !self.eat(b'>') {
            return Err(self.error("unterminated capture group name"));
        }
        let name =
            String::from_utf16(&units).map_err(|_| self.error("invalid capture group name"))?;
        if name.is_empty()
            || !name
                .chars()
                .enumerate()
                .all(|(index, ch)| identifier_character(ch, index == 0))
        {
            return Err(self.error("invalid capture group name"));
        }
        Ok(name)
    }

    fn decimal(&mut self) -> usize {
        let mut value = 0usize;
        while let Some(ch @ 0x30..=0x39) = self.peek() {
            value = value
                .saturating_mul(10)
                .saturating_add(usize::from(ch - 0x30));
            self.pos += 1;
        }
        value
    }

    fn quantifier(&mut self) -> Result<Option<(usize, usize, bool)>, String> {
        let bounds = match self.peek() {
            Some(0x2a) => {
                self.pos += 1;
                (0, usize::MAX)
            }
            Some(0x2b) => {
                self.pos += 1;
                (1, usize::MAX)
            }
            Some(0x3f) => {
                self.pos += 1;
                (0, 1)
            }
            Some(0x7b) => {
                let start = self.pos;
                self.pos += 1;
                let low_start = self.pos;
                // V8 saturates finite repeat bounds at its signed 32-bit counter limit.
                let min = self.decimal().min(i32::MAX as usize);
                if low_start == self.pos {
                    self.pos = start;
                    return Ok(None);
                }
                let max = if self.eat(b',') {
                    let high_start = self.pos;
                    let value = self.decimal().min(i32::MAX as usize);
                    if high_start == self.pos {
                        usize::MAX
                    } else {
                        value
                    }
                } else {
                    min
                };
                if !self.eat(b'}') {
                    self.pos = start;
                    return Ok(None);
                }
                if min > max {
                    return Err(self.error("quantifier range is out of order"));
                }
                (min, max)
            }
            _ => return Ok(None),
        };
        Ok(Some((bounds.0, bounds.1, self.eat(b'?'))))
    }

    fn hex_escape(&mut self, count: usize) -> Option<u16> {
        let digits = self.source.get(self.pos..self.pos + count)?;
        let mut unit = 0;
        for &digit in digits {
            unit = unit * 16 + hex(digit)?;
        }
        self.pos += count;
        Some(unit)
    }

    fn escape(&mut self, in_class: bool) -> Result<ClassAtom, String> {
        let ch = self
            .peek()
            .ok_or_else(|| self.error("trailing backslash"))?;
        self.pos += 1;
        let unit = match ch {
            0x64 | 0x44 | 0x77 | 0x57 | 0x73 | 0x53 => return Ok(ClassAtom::Set(ch)),
            0x62 if in_class => 8,
            0x74 => 9,
            0x6e => 10,
            0x76 => 11,
            0x66 => 12,
            0x72 => 13,
            0x63 => {
                if let Some(next) = self.peek()
                    && (matches!(next, 0x41..=0x5a | 0x61..=0x7a)
                        || in_class && matches!(next, 0x30..=0x39 | 0x5f))
                {
                    self.pos += 1;
                    next % 32
                } else {
                    // Annex B keeps the backslash and reparses the c as a separate atom.
                    self.pos -= 1;
                    0x5c
                }
            }
            0x78 => self.hex_escape(2).unwrap_or(ch),
            0x75 => self.hex_escape(4).unwrap_or(ch),
            0x30..=0x37 => {
                let mut value = ch - 0x30;
                let limit = if ch <= 0x33 { 2 } else { 1 };
                for _ in 0..limit {
                    if let Some(next @ 0x30..=0x37) = self.peek() {
                        value = value * 8 + next - 0x30;
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                value
            }
            _ => ch,
        };
        Ok(ClassAtom::Unit(unit))
    }

    fn class_atom(&mut self) -> Result<ClassAtom, String> {
        if self.eat(b'\\') {
            self.escape(true)
        } else {
            let unit = self
                .peek()
                .ok_or_else(|| self.error("unterminated class"))?;
            self.pos += 1;
            Ok(ClassAtom::Unit(unit))
        }
    }

    fn add_class_atom(bits: &mut [u64; 1024], atom: ClassAtom, ignore_case: bool) {
        match atom {
            ClassAtom::Unit(unit) => set_bit(
                bits,
                if ignore_case {
                    canonicalize(unit)
                } else {
                    unit
                },
            ),
            ClassAtom::Set(kind) => {
                let table = builtin_class_bits(kind);
                for (dst, &src) in bits.iter_mut().zip(table.iter()) {
                    *dst |= src;
                }
            }
        }
    }

    fn class_from_atom(&self, kind: u16, ignore_case: bool) -> Expr {
        let mut bits = Box::new([0; 1024]);
        Self::add_class_atom(&mut bits, ClassAtom::Set(kind), ignore_case);
        Expr::Class(bits, false, ignore_case)
    }

    fn class(&mut self, flags: Flags) -> Result<Expr, String> {
        let invert = self.eat(b'^');
        let mut bits = Box::new([0; 1024]);
        loop {
            if self.eat(b']') {
                break;
            }
            if self.peek().is_none() {
                return Err(self.error("unterminated class"));
            }
            let left = self.class_atom()?;
            if self.peek() == Some(0x2d) && self.source.get(self.pos + 1) != Some(&0x5d) {
                self.pos += 1;
                let right = self.class_atom()?;
                if let (ClassAtom::Unit(start), ClassAtom::Unit(end)) = (left, right) {
                    if start > end {
                        return Err(self.error("class range is out of order"));
                    }
                    for unit in start..=end {
                        Self::add_class_atom(&mut bits, ClassAtom::Unit(unit), flags.ignore_case);
                    }
                } else {
                    for atom in [left, ClassAtom::Unit(0x2d), right] {
                        Self::add_class_atom(&mut bits, atom, flags.ignore_case);
                    }
                }
            } else {
                Self::add_class_atom(&mut bits, left, flags.ignore_case);
            }
        }
        Ok(Expr::Class(bits, invert, flags.ignore_case))
    }
}

#[derive(Clone, Copy)]
enum ClassAtom {
    Unit(u16),
    Set(u16),
}

fn hex(unit: u16) -> Option<u16> {
    match unit {
        0x30..=0x39 => Some(unit - 0x30),
        0x41..=0x46 => Some(unit - 0x41 + 10),
        0x61..=0x66 => Some(unit - 0x61 + 10),
        _ => None,
    }
}

fn builtin_class_bits(kind: u16) -> &'static [u64; 1024] {
    fn build(kind: u16) -> Box<[u64; 1024]> {
        let mut bits = Box::new([0u64; 1024]);
        let want = kind & 0x20 != 0;
        let base = kind | 0x20;
        for unit in 0..=u16::MAX {
            let found = match base {
                0x64 => (0x30..=0x39).contains(&unit),
                0x77 => word(unit),
                _ => space(unit),
            };
            if found == want {
                set_bit(&mut bits, unit);
            }
        }
        bits
    }
    static DIGITS: LazyLock<Box<[u64; 1024]>> = LazyLock::new(|| build(0x64));
    static NON_DIGITS: LazyLock<Box<[u64; 1024]>> = LazyLock::new(|| build(0x44));
    static WORDS: LazyLock<Box<[u64; 1024]>> = LazyLock::new(|| build(0x77));
    static NON_WORDS: LazyLock<Box<[u64; 1024]>> = LazyLock::new(|| build(0x57));
    static SPACES: LazyLock<Box<[u64; 1024]>> = LazyLock::new(|| build(0x73));
    static NON_SPACES: LazyLock<Box<[u64; 1024]>> = LazyLock::new(|| build(0x53));
    match kind {
        0x64 => &DIGITS,
        0x44 => &NON_DIGITS,
        0x77 => &WORDS,
        0x57 => &NON_WORDS,
        0x73 => &SPACES,
        _ => &NON_SPACES,
    }
}

struct AnchoredDotSplit {
    delim: String,
    dot_all: bool,
    prefix_lazy: bool,
    prefix_cap: Option<usize>,
    suffix_cap: Option<usize>,
    end_anchored: bool,
}

enum FastPlan {
    /// Non-empty case-sensitive literal (valid UTF-8, no surrogates).
    LiteralUtf8(String),
    /// Non-empty ASCII case-insensitive literal (ECMAScript non-u canonicalization never folds
    /// non-ASCII into ASCII, so direct byte scanning is exact on all UTF-8 inputs).
    LiteralAsciiCi {
        lower: Vec<u8>,
        first_lo: u8,
        first_hi: u8,
    },
    /// Compiled Rust `regex::Regex` whose behavior matches ECMAScript bit-for-bit on pure ASCII
    /// inputs (and when `!has_multiline_cr_risk || !value.contains('\r')`).
    /// When `dot_split` is `Some`, anchored `^.*<delim>.*$` runs directly via `find`/`rfind`
    /// across full UTF-8 without invoking the regex capture VM.
    NativeAscii {
        re: regex::Regex,
        has_multiline_cr_risk: bool,
        dot_split: Option<AnchoredDotSplit>,
    },
    None,
}

fn match_dot_star(expr: &Expr) -> Option<(bool, bool, Option<usize>)> {
    fn unwrap_seq(e: &Expr) -> &Expr {
        match e {
            Expr::Sequence(s) if s.len() == 1 => unwrap_seq(&s[0]),
            other => other,
        }
    }
    let (cap, inner) = match unwrap_seq(expr) {
        Expr::Capture(idx, body) => (Some(*idx), unwrap_seq(body)),
        other => (None, other),
    };
    match inner {
        Expr::Repeat {
            atom,
            min: 0,
            max: usize::MAX,
            lazy,
            captures,
        } if captures.is_empty() => match **atom {
            Expr::Dot(dot_all) => Some((dot_all, *lazy, cap)),
            _ => None,
        },
        _ => None,
    }
}

fn extract_anchored_dot_split(expr: &Expr) -> Option<AnchoredDotSplit> {
    let Expr::Sequence(seq) = expr else {
        return None;
    };
    if seq.len() < 3 || !matches!(seq[0], Expr::Start(false)) {
        return None;
    }
    let (dot_all, prefix_lazy, prefix_cap) = match_dot_star(&seq[1])?;
    let mut i = 2;
    let mut units = Vec::new();
    while i < seq.len() {
        if let Expr::Unit(u, false) = seq[i] {
            units.push(u);
            i += 1;
        } else {
            break;
        }
    }
    if units.is_empty() {
        return None;
    }
    let delim = String::from_utf16(&units).ok()?;
    let (end_anchored, suffix_cap) = match &seq[i..] {
        [] => (false, None),
        [tail, Expr::End(false)] => {
            let (tail_dot_all, _, cap) = match_dot_star(tail)?;
            if tail_dot_all != dot_all {
                return None;
            }
            (true, cap)
        }
        _ => return None,
    };
    Some(AnchoredDotSplit {
        delim,
        dot_all,
        prefix_lazy,
        prefix_cap,
        suffix_cap,
        end_anchored,
    })
}

fn extract_literal_plan(expr: &Expr) -> Option<FastPlan> {
    let mut units = Vec::new();
    let mut ignore_case: Option<bool> = None;
    fn collect(expr: &Expr, units: &mut Vec<u16>, ic: &mut Option<bool>) -> bool {
        match expr {
            Expr::Unit(u, case_i) => {
                if let Some(prev) = *ic {
                    if prev != *case_i {
                        return false;
                    }
                } else {
                    *ic = Some(*case_i);
                }
                units.push(*u);
                true
            }
            Expr::Sequence(seq) => seq.iter().all(|e| collect(e, units, ic)),
            _ => false,
        }
    }
    if !collect(expr, &mut units, &mut ignore_case) || units.is_empty() {
        return None;
    }
    let ic = ignore_case.unwrap_or(false);
    if !ic {
        let needle = String::from_utf16(&units).ok()?;
        Some(FastPlan::LiteralUtf8(needle))
    } else if units.iter().all(|&u| u < 128) {
        let lower: Vec<u8> = units
            .iter()
            .map(|&u| (u as u8).to_ascii_lowercase())
            .collect();
        let first_lo = lower[0];
        let first_hi = first_lo.to_ascii_uppercase();
        Some(FastPlan::LiteralAsciiCi {
            lower,
            first_lo,
            first_hi,
        })
    } else {
        None
    }
}

fn is_strictly_nonempty_flat(expr: &Expr) -> bool {
    match expr {
        Expr::Unit(..) | Expr::Class(..) | Expr::Dot(..) => true,
        Expr::Sequence(seq) => {
            seq.iter()
                .all(|e| !matches!(e, Expr::Repeat { .. } | Expr::Capture(..)))
                && seq.iter().any(is_strictly_nonempty_flat)
        }
        Expr::Alternative(alts) => !alts.is_empty() && alts.iter().all(is_strictly_nonempty_flat),
        _ => false,
    }
}

fn push_ascii_byte_escaped(out: &mut String, byte: u8) {
    use std::fmt::Write as _;
    let _ = write!(out, "\\x{byte:02x}");
}

fn translate_expr_to_ascii_regex(
    expr: &Expr,
    out: &mut String,
    has_multiline_cr_risk: &mut bool,
    in_repeat: bool,
) -> bool {
    use std::fmt::Write as _;
    match expr {
        Expr::Sequence(seq) => {
            for item in seq {
                if !translate_expr_to_ascii_regex(item, out, has_multiline_cr_risk, in_repeat) {
                    return false;
                }
            }
            true
        }
        Expr::Alternative(alts) => {
            if alts.is_empty() {
                return false;
            }
            out.push_str("(?:");
            for (idx, alt) in alts.iter().enumerate() {
                if idx > 0 {
                    out.push('|');
                }
                if !translate_expr_to_ascii_regex(alt, out, has_multiline_cr_risk, in_repeat) {
                    return false;
                }
            }
            out.push(')');
            true
        }
        Expr::Unit(unit, ignore_case) => {
            if *unit >= 128 {
                // Impossible to match in an ASCII-only haystack (valid UTF-8 under `(?-u)`).
                out.push_str("(?-u:\\b\\B)");
                return true;
            }
            let b = *unit as u8;
            if *ignore_case && b.is_ascii_alphabetic() {
                out.push('[');
                out.push(b.to_ascii_lowercase() as char);
                out.push(b.to_ascii_uppercase() as char);
                out.push(']');
            } else {
                push_ascii_byte_escaped(out, b);
            }
            true
        }
        Expr::Class(bits, invert, ignore_case) => {
            let mut matched = [false; 128];
            let mut any = false;
            for b in 0u8..128 {
                let key = if *ignore_case {
                    canonicalize(u16::from(b))
                } else {
                    u16::from(b)
                };
                let hit = has_bit(bits, key) != *invert;
                matched[usize::from(b)] = hit;
                any |= hit;
            }
            if !any {
                out.push_str("(?-u:\\b\\B)");
                return true;
            }
            out.push('[');
            let mut b = 0usize;
            while b < 128 {
                if !matched[b] {
                    b += 1;
                    continue;
                }
                let start = b;
                while b + 1 < 128 && matched[b + 1] {
                    b += 1;
                }
                push_ascii_byte_escaped(out, start as u8);
                if b > start {
                    out.push('-');
                    push_ascii_byte_escaped(out, b as u8);
                }
                b += 1;
            }
            out.push(']');
            true
        }
        Expr::Dot(dot_all) => {
            if *dot_all {
                out.push_str("[\\x00-\\x7f]");
            } else {
                // Explicit ASCII positive class so `unicode(false)` accepts UTF-8 `regex::Regex`.
                out.push_str("[\\x00-\\x09\\x0b\\x0c\\x0e-\\x7f]");
            }
            true
        }
        Expr::Start(multiline) => {
            if *multiline {
                *has_multiline_cr_risk = true;
                out.push_str("(?m:^)");
            } else {
                out.push_str("\\A");
            }
            true
        }
        Expr::End(multiline) => {
            if *multiline {
                *has_multiline_cr_risk = true;
                out.push_str("(?m:$)");
            } else {
                out.push_str("\\z");
            }
            true
        }
        Expr::Boundary(positive) => {
            out.push_str(if *positive { "(?-u:\\b)" } else { "(?-u:\\B)" });
            true
        }
        Expr::Capture(_, inner) => {
            if in_repeat {
                return false;
            }
            out.push('(');
            if !translate_expr_to_ascii_regex(inner, out, has_multiline_cr_risk, in_repeat) {
                return false;
            }
            out.push(')');
            true
        }
        Expr::Repeat {
            atom,
            min,
            max,
            lazy,
            captures,
        } => {
            // Keep nested repeats and capture-clearing repeats in the step-budgeted VM.
            if in_repeat || !captures.is_empty() || !is_strictly_nonempty_flat(atom) {
                return false;
            }
            if *min > 100 || (*max != usize::MAX && *max > 100) {
                return false;
            }
            out.push_str("(?:");
            if !translate_expr_to_ascii_regex(atom, out, has_multiline_cr_risk, true) {
                return false;
            }
            out.push(')');
            match (*min, *max) {
                (0, usize::MAX) => out.push('*'),
                (1, usize::MAX) => out.push('+'),
                (0, 1) => out.push('?'),
                (lo, usize::MAX) => {
                    let _ = write!(out, "{{{lo},}}");
                }
                (lo, hi) if lo == hi => {
                    let _ = write!(out, "{{{lo}}}");
                }
                (lo, hi) => {
                    let _ = write!(out, "{{{lo},{hi}}}");
                }
            }
            if *lazy {
                out.push('?');
            }
            true
        }
        Expr::Backref(..) | Expr::NamedBackref(..) | Expr::Look(..) => false,
    }
}

fn build_fast_plan(expr: &Expr) -> FastPlan {
    if let Some(lit) = extract_literal_plan(expr) {
        return lit;
    }
    let dot_split = extract_anchored_dot_split(expr);
    let mut src = String::from("(?-u)");
    let mut has_multiline_cr_risk = false;
    if translate_expr_to_ascii_regex(expr, &mut src, &mut has_multiline_cr_risk, false)
        && let Ok(re) = regex::RegexBuilder::new(&src).unicode(false).build()
    {
        return FastPlan::NativeAscii {
            re,
            has_multiline_cr_risk,
            dot_split,
        };
    }
    FastPlan::None
}

fn is_always_start_anchored(expr: &Expr) -> bool {
    match expr {
        Expr::Start(false) => true,
        Expr::Sequence(seq) => seq.first().is_some_and(is_always_start_anchored),
        Expr::Capture(_, inner) => is_always_start_anchored(inner),
        Expr::Alternative(alts) => !alts.is_empty() && alts.iter().all(is_always_start_anchored),
        _ => false,
    }
}

pub(crate) struct Regex {
    expr: Expr,
    captures: usize,
    names: BTreeMap<String, Vec<usize>>,
    fast: FastPlan,
    anchored_start: bool,
}

impl Regex {
    pub(crate) fn new(pattern: &str, regex: bool, case_sensitive: bool) -> Result<Self, String> {
        let source = pattern.encode_utf16().collect::<Vec<_>>();
        if !regex {
            let expr = Expr::Sequence(
                source
                    .into_iter()
                    .map(|unit| Expr::Unit(unit, !case_sensitive))
                    .collect(),
            );
            let fast = build_fast_plan(&expr);
            return Ok(Self {
                expr,
                captures: 0,
                names: BTreeMap::new(),
                fast,
                anchored_start: false,
            });
        }
        // First pass counts forward numeric references and enables named-reference grammar.
        let mut total_captures = 0;
        let mut has_names = false;
        let mut in_class = false;
        let mut pos = 0;
        while pos < source.len() {
            match source[pos] {
                0x5c => pos += 1,
                0x5b if !in_class => in_class = true,
                0x5d => in_class = false,
                0x28 if !in_class => {
                    let named = source.get(pos + 1) == Some(&0x3f)
                        && source.get(pos + 2) == Some(&0x3c)
                        && !matches!(source.get(pos + 3), Some(0x3d | 0x21));
                    if named || source.get(pos + 1) != Some(&0x3f) {
                        total_captures += 1;
                    }
                    has_names |= named;
                }
                _ => {}
            }
            pos += 1;
        }
        let mut parser = Parser {
            source,
            pos: 0,
            captures: 0,
            total_captures,
            has_names,
            names: BTreeMap::new(),
            references: Vec::new(),
            depth: 0,
        };
        let (expr, _) = parser.disjunction(Flags {
            ignore_case: !case_sensitive,
            multiline: false,
            dot_all: false,
        })?;
        if parser.pos != parser.source.len() {
            return Err(parser.error("unmatched closing parenthesis"));
        }
        if parser
            .references
            .iter()
            .any(|name| !parser.names.contains_key(name))
        {
            return Err(parser.error("unknown named capture reference"));
        }
        let fast = build_fast_plan(&expr);
        let anchored_start = is_always_start_anchored(&expr);
        Ok(Self {
            expr,
            captures: parser.captures,
            names: parser.names,
            fast,
            anchored_start,
        })
    }

    /// `replace` of a single value under a fresh request budget.
    #[cfg(test)]
    pub(crate) fn replace(&self, value: &str, replacement: &str) -> Result<String, String> {
        self.replace_within(value, replacement, &mut Budget::for_batch(Arc::default()))
    }

    /// `String.prototype.replace(globalRegExp, replacement)`, spending steps from `budget`,
    /// which the caller shares across every value of one request.
    pub(crate) fn replace_within(
        &self,
        value: &str,
        replacement: &str,
        budget: &mut Budget,
    ) -> Result<String, String> {
        if budget.can_use_fast_path() {
            match &self.fast {
                FastPlan::LiteralUtf8(needle) => {
                    return self.replace_literal_utf8(value, needle, replacement, budget);
                }
                FastPlan::LiteralAsciiCi {
                    lower,
                    first_lo,
                    first_hi,
                } => {
                    return self.replace_literal_ascii_ci(
                        value,
                        lower,
                        *first_lo,
                        *first_hi,
                        replacement,
                        budget,
                    );
                }
                FastPlan::NativeAscii {
                    re,
                    has_multiline_cr_risk,
                    dot_split,
                } => {
                    if let Some(split) = dot_split
                        && (split.dot_all || !has_js_line_terminator(value))
                    {
                        let pos = if split.prefix_lazy {
                            value.find(split.delim.as_str())
                        } else {
                            value.rfind(split.delim.as_str())
                        };
                        let dlen = split.delim.len();
                        return self.replace_fast_utf8(
                            value,
                            replacement,
                            budget,
                            true,
                            |_| {
                                pos.map(|p| {
                                    (
                                        0,
                                        if split.end_anchored {
                                            value.len()
                                        } else {
                                            p + dlen
                                        },
                                    )
                                })
                            },
                            |idx| {
                                let p = pos?;
                                if Some(idx) == split.prefix_cap {
                                    Some((0, p))
                                } else if Some(idx) == split.suffix_cap {
                                    Some((p + dlen, value.len()))
                                } else {
                                    None
                                }
                            },
                        );
                    }
                    if value.is_ascii()
                        && (!*has_multiline_cr_risk || !value.as_bytes().contains(&b'\r'))
                    {
                        return self.replace_native_ascii(value, re, replacement, budget);
                    }
                }
                _ => {}
            }
        }
        let input = value.encode_utf16().collect::<Vec<_>>();
        let replacement = replacement.encode_utf16().collect::<Vec<_>>();
        let mut out = Vec::with_capacity(input.len());
        let mut next = 0;
        let mut copied = 0;
        let max_start = if self.anchored_start { 0 } else { input.len() };
        let mut tasks = Vec::with_capacity(16);
        let mut choices = Vec::new();
        let mut state = MatchState {
            pos: 0,
            captures: vec![None; self.captures + 1],
        };
        while next <= max_start {
            state.pos = next;
            state.captures.fill(None);
            if self.run_with_scratch(
                &input,
                &self.expr,
                &mut state,
                false,
                budget,
                &mut tasks,
                &mut choices,
            )? {
                append_output(&mut out, &input[copied..next])?;
                state.captures[0] = Some((next, state.pos));
                self.substitute(&mut out, &input, &replacement, &state)?;
                copied = state.pos;
                next = state.pos + usize::from(state.pos == next);
            } else {
                next += 1;
            }
        }
        append_output(&mut out, &input[copied..])?;
        Ok(String::from_utf16_lossy(&out))
    }

    fn replace_fast_utf8(
        &self,
        value: &str,
        replacement: &str,
        budget: &mut Budget,
        anchored: bool,
        mut find_next: impl FnMut(usize) -> Option<(usize, usize)>,
        get_cap: impl Fn(usize) -> Option<(usize, usize)>,
    ) -> Result<String, String> {
        budget.charge_fast(value.len())?;
        let Some(mut span) = find_next(0) else {
            return Ok(value.to_owned());
        };
        let has_dollar = replacement.contains('$');
        let mut out = String::with_capacity(value.len());
        let mut out_utf16 = None;
        let mut copied = 0usize;
        loop {
            let (start, end) = span;
            append_utf8(&mut out, &mut out_utf16, &value[copied..start])?;
            if has_dollar {
                self.substitute_utf8(
                    &mut out,
                    &mut out_utf16,
                    value,
                    replacement,
                    (start, end),
                    &get_cap,
                )?;
            } else {
                append_utf8(&mut out, &mut out_utf16, replacement)?;
            }
            copied = end;
            if anchored {
                break;
            }
            let next = end + usize::from(end == start);
            if next > value.len() {
                break;
            }
            budget.step()?;
            let Some(matched) = find_next(next) else {
                break;
            };
            span = matched;
        }
        append_utf8(&mut out, &mut out_utf16, &value[copied..])?;
        Ok(out)
    }

    fn replace_literal_utf8(
        &self,
        value: &str,
        needle: &str,
        replacement: &str,
        budget: &mut Budget,
    ) -> Result<String, String> {
        let (bytes, nb) = (value.as_bytes(), needle.as_bytes());
        let nlen = nb.len();
        if bytes.len() < nlen {
            budget.charge_fast(value.len())?;
            return Ok(value.to_owned());
        }
        let (first, last_off, last) = (nb[0], nlen - 1, nb[nlen - 1]);
        self.replace_fast_utf8(
            value,
            replacement,
            budget,
            false,
            |mut i| {
                let limit = bytes.len() - nlen;
                while i <= limit {
                    if bytes[i] == first && bytes[i + last_off] == last && &bytes[i..i + nlen] == nb
                    {
                        return Some((i, i + nlen));
                    }
                    i += 1;
                }
                None
            },
            |_| None,
        )
    }

    fn replace_literal_ascii_ci(
        &self,
        value: &str,
        lower: &[u8],
        first_lo: u8,
        first_hi: u8,
        replacement: &str,
        budget: &mut Budget,
    ) -> Result<String, String> {
        let (bytes, nlen) = (value.as_bytes(), lower.len());
        if bytes.len() < nlen {
            budget.charge_fast(value.len())?;
            return Ok(value.to_owned());
        }
        let (last_off, last_lo) = (nlen - 1, lower[nlen - 1]);
        let last_hi = last_lo.to_ascii_uppercase();
        self.replace_fast_utf8(
            value,
            replacement,
            budget,
            false,
            |mut i| {
                let limit = bytes.len() - nlen;
                while i <= limit {
                    let b = bytes[i];
                    if (b == first_lo || b == first_hi)
                        && (bytes[i + last_off] == last_lo || bytes[i + last_off] == last_hi)
                        && bytes[i..i + nlen].eq_ignore_ascii_case(lower)
                    {
                        return Some((i, i + nlen));
                    }
                    i += 1;
                }
                None
            },
            |_| None,
        )
    }

    fn replace_native_ascii(
        &self,
        value: &str,
        re: &regex::Regex,
        replacement: &str,
        budget: &mut Budget,
    ) -> Result<String, String> {
        let need_captures = self.captures > 0 && replacement.contains('$');
        let locs = std::cell::RefCell::new(need_captures.then(|| re.capture_locations()));
        self.replace_fast_utf8(
            value,
            replacement,
            budget,
            self.anchored_start,
            |at| {
                let mut guard = locs.borrow_mut();
                match guard.as_mut() {
                    Some(l) => re.captures_read_at(l, value, at),
                    None => re.find_at(value, at),
                }
                .map(|m| (m.start(), m.end()))
            },
            |idx| locs.borrow().as_ref().and_then(|l| l.get(idx)),
        )
    }

    fn substitute_utf8(
        &self,
        out: &mut String,
        out_utf16: &mut Option<usize>,
        input: &str,
        template: &str,
        whole: (usize, usize),
        get_cap: &impl Fn(usize) -> Option<(usize, usize)>,
    ) -> Result<(), String> {
        let (start, end) = whole;
        let bytes = template.as_bytes();
        let mut pos = 0usize;
        while pos < bytes.len() {
            if bytes[pos] == b'$'
                && let Some(&next) = bytes.get(pos + 1)
            {
                let mut consumed = 2;
                let range: Option<(usize, usize)> = match next {
                    b'$' => {
                        append_utf8(out, out_utf16, "$")?;
                        Some((0, 0))
                    }
                    b'&' => Some((start, end)),
                    b'`' => Some((0, start)),
                    b'\'' => Some((end, input.len())),
                    b'0'..=b'9' => {
                        let first = usize::from(next - b'0');
                        let index = match bytes.get(pos + 2).filter(|b| b.is_ascii_digit()) {
                            Some(&d2)
                                if (1..=self.captures)
                                    .contains(&(first * 10 + usize::from(d2 - b'0'))) =>
                            {
                                consumed = 3;
                                first * 10 + usize::from(d2 - b'0')
                            }
                            _ => first,
                        };
                        (1..=self.captures)
                            .contains(&index)
                            .then(|| get_cap(index).unwrap_or((0, 0)))
                    }
                    b'<' if !self.names.is_empty() => template[pos + 2..].find('>').map(|close| {
                        consumed = close + 3;
                        self.names
                            .get(&template[pos + 2..pos + 2 + close])
                            .and_then(|ids| ids.iter().find_map(|&i| get_cap(i)))
                            .unwrap_or((0, 0))
                    }),
                    _ => None,
                };
                if let Some((s, e)) = range {
                    append_utf8(out, out_utf16, &input[s..e])?;
                    pos += consumed;
                    continue;
                }
            }
            let next_dollar = bytes[pos + 1..]
                .iter()
                .position(|&b| b == b'$')
                .map_or(bytes.len(), |r| pos + 1 + r);
            append_utf8(out, out_utf16, &template[pos..next_dollar])?;
            pos = next_dollar;
        }
        Ok(())
    }

    fn substitute(
        &self,
        out: &mut Vec<u16>,
        input: &[u16],
        template: &[u16],
        matched: &MatchState,
    ) -> Result<(), String> {
        let (start, end) = matched.captures[0].expect("a successful match records capture 0");
        let mut pos = 0;
        while pos < template.len() {
            if template[pos] == 0x24
                && let Some(&next) = template.get(pos + 1)
            {
                let mut consumed = 2;
                let range = match next {
                    0x24 => {
                        append_output(out, &[0x24])?;
                        Some((0, 0))
                    }
                    0x26 => Some((start, end)),
                    0x60 => Some((0, start)),
                    0x27 => Some((end, input.len())),
                    0x30..=0x39 => {
                        let first = usize::from(next - 0x30);
                        let second = template
                            .get(pos + 2)
                            .filter(|unit| (0x30..=0x39).contains(*unit));
                        let index = if let Some(second) = second
                            && first * 10 + usize::from(second - 0x30) <= self.captures
                            && first * 10 + usize::from(second - 0x30) != 0
                        {
                            consumed = 3;
                            first * 10 + usize::from(second - 0x30)
                        } else {
                            first
                        };
                        if index > 0 && index <= self.captures {
                            Some(matched.captures[index].unwrap_or((0, 0)))
                        } else {
                            None
                        }
                    }
                    0x3c if !self.names.is_empty() => {
                        if let Some(close) =
                            template[pos + 2..].iter().position(|unit| *unit == 0x3e)
                        {
                            consumed = close + 3;
                            let name =
                                String::from_utf16_lossy(&template[pos + 2..pos + 2 + close]);
                            Some(
                                self.names
                                    .get(&name)
                                    .and_then(|indices| {
                                        indices.iter().find_map(|&i| matched.captures[i])
                                    })
                                    .unwrap_or((0, 0)),
                            )
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                if let Some((start, end)) = range {
                    append_output(out, &input[start..end])?;
                    pos += consumed;
                    continue;
                }
            }
            append_output(out, &[template[pos]])?;
            pos += 1;
        }
        Ok(())
    }

    fn run(
        &self,
        input: &[u16],
        expr: &Expr,
        mut state: MatchState,
        backward: bool,
        budget: &mut Budget,
    ) -> Result<Option<MatchState>, String> {
        let mut tasks = Vec::with_capacity(16);
        let mut choices = Vec::new();
        if self.run_with_scratch(
            input,
            expr,
            &mut state,
            backward,
            budget,
            &mut tasks,
            &mut choices,
        )? {
            Ok(Some(state))
        } else {
            Ok(None)
        }
    }

    fn run_with_scratch<'a>(
        &'a self,
        input: &[u16],
        expr: &'a Expr,
        state: &mut MatchState,
        backward: bool,
        budget: &mut Budget,
        tasks: &mut Vec<Task<'a>>,
        choices: &mut Vec<(MatchState, Vec<Task<'a>>)>,
    ) -> Result<bool, String> {
        tasks.clear();
        tasks.push(Task::Match(expr, backward));
        choices.clear();
        let initial_saved_bytes = budget.saved_bytes;
        let result = (|| {
            loop {
                budget.step()?;
                let Some(task) = tasks.pop() else {
                    return Ok(true);
                };
                let success = match task {
                    Task::Save(index, start) => {
                        state.captures[index] = Some((start.min(state.pos), start.max(state.pos)));
                        true
                    }
                    Task::RepeatEnd(repeat, count, previous, backward) => {
                        let Expr::Repeat { min, .. } = repeat else {
                            unreachable!()
                        };
                        if count >= *min && previous == state.pos {
                            false
                        } else {
                            tasks.push(Task::Repeat(repeat, count + 1, backward));
                            true
                        }
                    }
                    Task::Repeat(repeat, count, backward) => {
                        let Expr::Repeat {
                            atom,
                            min,
                            max,
                            lazy,
                            captures,
                        } = repeat
                        else {
                            unreachable!()
                        };
                        if count == *max {
                            true
                        } else {
                            if count >= *min {
                                budget
                                    .save_choice(state, tasks.len() + if *lazy { 2 } else { 0 })?;
                            }
                            if count < *min {
                                for index in captures.clone() {
                                    state.captures[index] = None;
                                }
                                tasks.push(Task::RepeatEnd(repeat, count, state.pos, backward));
                                tasks.push(Task::Match(atom, backward));
                            } else if *lazy {
                                let mut again = tasks.clone();
                                again.push(Task::RepeatEnd(repeat, count, state.pos, backward));
                                again.push(Task::Match(atom, backward));
                                let mut cleared = state.clone();
                                for index in captures.clone() {
                                    cleared.captures[index] = None;
                                }
                                choices.push((cleared, again));
                            } else {
                                choices.push((state.clone(), tasks.clone()));
                                for index in captures.clone() {
                                    state.captures[index] = None;
                                }
                                tasks.push(Task::RepeatEnd(repeat, count, state.pos, backward));
                                tasks.push(Task::Match(atom, backward));
                            }
                            true
                        }
                    }
                    Task::Match(expr, backward) => match expr {
                        Expr::Sequence(sequence) => {
                            if backward {
                                tasks.extend(
                                    sequence.iter().map(|expr| Task::Match(expr, backward)),
                                );
                            } else {
                                tasks.extend(
                                    sequence
                                        .iter()
                                        .rev()
                                        .map(|expr| Task::Match(expr, backward)),
                                );
                            }
                            true
                        }
                        Expr::Alternative(alternatives) => {
                            for alternative in alternatives[1..].iter().rev() {
                                budget.save_choice(state, tasks.len() + 1)?;
                                let mut branch = tasks.clone();
                                branch.push(Task::Match(alternative, backward));
                                choices.push((state.clone(), branch));
                            }
                            tasks.push(Task::Match(&alternatives[0], backward));
                            true
                        }
                        Expr::Capture(index, expr) => {
                            tasks.push(Task::Save(*index, state.pos));
                            tasks.push(Task::Match(expr, backward));
                            true
                        }
                        Expr::Repeat { .. } => {
                            tasks.push(Task::Repeat(expr, 0, backward));
                            true
                        }
                        Expr::Look(expr, positive, backward) => {
                            let result = self.run(input, expr, state.clone(), *backward, budget)?;
                            if let Some(result) = result {
                                if *positive {
                                    state.captures = result.captures;
                                    true
                                } else {
                                    false
                                }
                            } else {
                                !positive
                            }
                        }
                        Expr::Start(multiline) => {
                            state.pos == 0 || *multiline && line_terminator(input[state.pos - 1])
                        }
                        Expr::End(multiline) => {
                            state.pos == input.len()
                                || *multiline && line_terminator(input[state.pos])
                        }
                        Expr::Boundary(positive) => {
                            let before = state.pos > 0 && word(input[state.pos - 1]);
                            let after = state.pos < input.len() && word(input[state.pos]);
                            (before != after) == *positive
                        }
                        Expr::Backref(index, ignore_case) => {
                            match_backref(input, state, *index, *ignore_case, backward)
                        }
                        Expr::NamedBackref(name, ignore_case) => {
                            let index = self.names[name]
                                .iter()
                                .copied()
                                .find(|&index| state.captures[index].is_some());
                            index.is_none_or(|index| {
                                match_backref(input, state, index, *ignore_case, backward)
                            })
                        }
                        Expr::Unit(..) | Expr::Class(..) | Expr::Dot(..) => {
                            let unit = if backward {
                                state.pos.checked_sub(1).and_then(|pos| input.get(pos))
                            } else {
                                input.get(state.pos)
                            };
                            if let Some(&unit) = unit {
                                let found = match expr {
                                    Expr::Unit(expected, ignore_case) => {
                                        equal(unit, *expected, *ignore_case)
                                    }
                                    Expr::Class(bits, invert, ignore_case) => {
                                        has_bit(
                                            bits,
                                            if *ignore_case {
                                                canonicalize(unit)
                                            } else {
                                                unit
                                            },
                                        ) != *invert
                                    }
                                    Expr::Dot(dot_all) => *dot_all || !line_terminator(unit),
                                    _ => unreachable!(),
                                };
                                if found {
                                    if backward {
                                        state.pos -= 1;
                                    } else {
                                        state.pos += 1;
                                    }
                                }
                                found
                            } else {
                                false
                            }
                        }
                    },
                };
                if !success {
                    if let Some((saved, continuation)) = choices.pop() {
                        budget.saved_bytes -= saved_choice_bytes(&saved, continuation.len());
                        *state = saved;
                        *tasks = continuation;
                    } else {
                        return Ok(false);
                    }
                }
            }
        })();
        budget.saved_bytes = initial_saved_bytes;
        result
    }
}

#[derive(Clone)]
struct MatchState {
    pos: usize,
    captures: Vec<Option<(usize, usize)>>,
}

#[derive(Clone)]
enum Task<'a> {
    Match(&'a Expr, bool),
    Save(usize, usize),
    Repeat(&'a Expr, usize, bool),
    RepeatEnd(&'a Expr, usize, usize, bool),
}

/// Work allowance of one find/replace request: a deterministic step cap, an overall deadline,
/// and a cancel flag checked on every step.
pub(crate) struct Budget {
    max_steps: u64,
    deadline: Instant,
    cancel: Arc<AtomicBool>,
    steps: u64,
    saved_bytes: usize,
    /// Raises `cancel` once this many steps ran, as a canceller on another thread would.
    #[cfg(test)]
    cancel_at: Option<u64>,
}

impl Budget {
    pub(crate) fn new(max_steps: u64, deadline: Instant, cancel: Arc<AtomicBool>) -> Self {
        Self {
            max_steps,
            deadline,
            cancel,
            steps: 0,
            saved_bytes: 0,
            #[cfg(test)]
            cancel_at: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn cancel_at(mut self, steps: u64) -> Self {
        self.cancel_at = Some(steps);
        self
    }

    /// The budget of one batch request ([`BATCH_MAX_STEPS`], [`BATCH_DEADLINE`]).
    pub(crate) fn for_batch(cancel: Arc<AtomicBool>) -> Self {
        Self::new(BATCH_MAX_STEPS, Instant::now() + BATCH_DEADLINE, cancel)
    }

    /// Steps spent so far.
    pub(crate) fn steps(&self) -> u64 {
        self.steps
    }

    fn can_use_fast_path(&self) -> bool {
        #[cfg(test)]
        {
            self.cancel_at.is_none()
        }
        #[cfg(not(test))]
        {
            true
        }
    }

    fn save_choice(&mut self, state: &MatchState, tasks: usize) -> Result<(), String> {
        let bytes = saved_choice_bytes(state, tasks);
        // Bound backtracking across nested lookarounds before cloning more paths.
        if self.saved_bytes + bytes > 64 * 1024 * 1024 {
            return Err("Find/Replace exceeded 64 MiB of backtracking state".into());
        }
        self.saved_bytes += bytes;
        Ok(())
    }

    fn charge_fast(&mut self, scan_bytes: usize) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED_ERROR.into());
        }
        let prev_bucket = self.steps / DEADLINE_CHECK_INTERVAL;
        let cost = (scan_bytes as u64 / 64).max(1);
        if self.steps >= self.max_steps || self.max_steps - self.steps < cost {
            self.steps = self.max_steps;
            return Err(STEP_LIMIT_ERROR.into());
        }
        self.steps += cost;
        if (self.steps / DEADLINE_CHECK_INTERVAL > prev_bucket
            || scan_bytes >= DEADLINE_CHECK_INTERVAL as usize)
            && Instant::now() >= self.deadline
        {
            return Err(DEADLINE_ERROR.into());
        }
        Ok(())
    }

    fn step(&mut self) -> Result<(), String> {
        #[cfg(test)]
        if self.cancel_at == Some(self.steps) {
            self.cancel.store(true, Ordering::Relaxed);
        }
        if self.cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED_ERROR.into());
        }
        if self.steps >= self.max_steps {
            return Err(STEP_LIMIT_ERROR.into());
        }
        self.steps += 1;
        if self.steps.is_multiple_of(DEADLINE_CHECK_INTERVAL) && Instant::now() >= self.deadline {
            Err(DEADLINE_ERROR.into())
        } else {
            Ok(())
        }
    }
}

fn append_utf8(out: &mut String, out_utf16: &mut Option<usize>, text: &str) -> Result<(), String> {
    const MAX_UTF16_UNITS: usize = 32 * 1024 * 1024;
    if out_utf16.is_some() || out.len().saturating_add(text.len()) > MAX_UTF16_UNITS {
        let current = *out_utf16.get_or_insert_with(|| out.encode_utf16().count());
        let add = if text.is_ascii() {
            text.len()
        } else {
            text.encode_utf16().count()
        };
        let next = current.saturating_add(add);
        if next > MAX_UTF16_UNITS {
            return Err("Find/Replace exceeded 64 MiB of UTF-16 output".into());
        }
        *out_utf16 = Some(next);
    }
    out.push_str(text);
    Ok(())
}

fn append_output(out: &mut Vec<u16>, units: &[u16]) -> Result<(), String> {
    // Prefix/suffix substitutions can otherwise allocate quadratically inside the desktop process.
    if out.len().saturating_add(units.len()) > 32 * 1024 * 1024 {
        return Err("Find/Replace exceeded 64 MiB of UTF-16 output".into());
    }
    out.extend_from_slice(units);
    Ok(())
}

fn saved_choice_bytes(state: &MatchState, tasks: usize) -> usize {
    size_of::<(MatchState, Vec<Task<'_>>)>()
        + state.captures.len() * size_of::<Option<(usize, usize)>>()
        + tasks * size_of::<Task<'_>>()
}

fn equal(left: u16, right: u16, ignore_case: bool) -> bool {
    left == right || ignore_case && canonicalize(left) == canonicalize(right)
}

fn match_backref(
    input: &[u16],
    state: &mut MatchState,
    index: usize,
    ignore_case: bool,
    backward: bool,
) -> bool {
    let Some((start, end)) = state.captures[index] else {
        return true;
    };
    let len = end - start;
    let next = if backward {
        state.pos.checked_sub(len)
    } else {
        state.pos.checked_add(len)
    };
    let Some(next) = next.filter(|&next| next <= input.len()) else {
        return false;
    };
    let offset = next.min(state.pos);
    if input[start..end]
        .iter()
        .zip(&input[offset..offset + len])
        .all(|(&a, &b)| equal(a, b, ignore_case))
    {
        state.pos = next;
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repetition_uses_heap_continuations_and_timeout_returns_an_error() {
        let regex = Regex::new("a+", true, true).unwrap();
        assert_eq!(regex.replace(&"a".repeat(32_768), "#").unwrap(), "#");
        let mut budget = Budget::new(u64::MAX, Instant::now(), Arc::default());
        budget.steps = DEADLINE_CHECK_INTERVAL - 1;
        let state = MatchState {
            pos: 0,
            captures: vec![None],
        };
        assert_eq!(
            regex
                .run(&[0x61], &regex.expr, state, false, &mut budget)
                .err()
                .unwrap(),
            DEADLINE_ERROR
        );
        let mut budget = Budget::for_batch(Arc::default());
        budget.saved_bytes = 64 * 1024 * 1024;
        let state = MatchState {
            pos: 0,
            captures: vec![None],
        };
        assert_eq!(
            regex
                .run(&[0x61], &regex.expr, state, false, &mut budget)
                .err()
                .unwrap(),
            "Find/Replace exceeded 64 MiB of backtracking state"
        );
        assert_eq!(
            append_output(&mut Vec::new(), &vec![0; 32 * 1024 * 1024 + 1]).unwrap_err(),
            "Find/Replace exceeded 64 MiB of UTF-16 output"
        );
        let deeply_nested = format!("{}a{}", "(?:".repeat(128), ")".repeat(128));
        assert!(Regex::new(&deeply_nested, true, true).is_err());
    }

    /// One budget spans every value: a catastrophic pattern stops at the shared cap instead of
    /// spending a fresh allowance on each value.
    #[test]
    fn the_step_cap_is_shared_across_values() {
        let regex = Regex::new("^(a+)+$", true, true).unwrap();
        let value = format!("{}b", "a".repeat(24));
        let mut budget = Budget::new(
            50_000,
            Instant::now() + Duration::from_secs(3600),
            Arc::default(),
        );
        let mut evaluated = 0;
        let error = (0..1_000)
            .find_map(|_| {
                evaluated += 1;
                regex.replace_within(&value, "x", &mut budget).err()
            })
            .unwrap();
        assert_eq!(error, STEP_LIMIT_ERROR);
        assert_eq!(budget.steps(), 50_000, "stops exactly at the cap");
        assert_eq!(evaluated, 1, "the first value already exhausts the request");
    }

    #[test]
    fn a_raised_cancel_flag_stops_the_next_step() {
        let regex = Regex::new("^(a+)+$", true, true).unwrap();
        let value = format!("{}b", "a".repeat(24));
        let cancel = Arc::new(AtomicBool::new(false));
        let mut budget = Budget::new(
            u64::MAX,
            Instant::now() + Duration::from_secs(3600),
            Arc::clone(&cancel),
        );
        assert_eq!(regex.replace_within("aaa", "x", &mut budget).unwrap(), "x");
        let before = budget.steps();
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(
            regex.replace_within(&value, "x", &mut budget).unwrap_err(),
            CANCELLED_ERROR
        );
        assert_eq!(budget.steps(), before, "no step runs once the flag is up");
    }

    #[test]
    fn fast_plan_matches_vm_on_adversarial_cases_and_builtin_classes() {
        // 1. Exhaustive check of builtin_class_bits vs canonicalize(unit) across all 65536 u16s.
        for kind in [0x64u16, 0x44, 0x77, 0x57, 0x73, 0x53] {
            let table = builtin_class_bits(kind);
            let want = kind & 0x20 != 0;
            let base = kind | 0x20;
            for ignore_case in [false, true] {
                let mut orig = Box::new([0u64; 1024]);
                for unit in 0..=u16::MAX {
                    let found = match base {
                        0x64 => (0x30..=0x39).contains(&unit),
                        0x77 => word(unit),
                        _ => space(unit),
                    };
                    if found == want {
                        set_bit(
                            &mut orig,
                            if ignore_case {
                                canonicalize(unit)
                            } else {
                                unit
                            },
                        );
                    }
                }
                for unit in 0..=u16::MAX {
                    let key = if ignore_case {
                        canonicalize(unit)
                    } else {
                        unit
                    };
                    assert_eq!(
                        has_bit(table, key),
                        has_bit(&orig, key),
                        "builtin_class_bits mismatch kind=0x{kind:02x} ic={ignore_case} unit=0x{unit:04x}"
                    );
                }
            }
        }

        // 2. Differential fuzz FastPlan vs VM (FastPlan::None) across adversarial patterns/inputs/replacements.
        let patterns: &[(&str, bool, bool)] = &[
            ("", false, true),
            ("", false, false),
            ("", true, true),
            ("a", false, true),
            ("a", false, false),
            ("abc", false, true),
            ("AbC", false, false),
            ("é", false, true),
            ("é", false, false),
            ("😀", false, true),
            ("😀", false, false),
            (r"a+", true, true),
            (r"a*", true, true),
            (r"a?", true, true),
            (r"a+?", true, true),
            (r"a*?", true, true),
            (r"a{0}", true, true),
            (r"a{0,0}", true, true),
            (r"a{0,2}", true, true),
            (r"a{2,4}", true, true),
            (r"a{2,4}?", true, true),
            (r"(?:a|ab)+", true, true),
            (r"(?:ab|a)+", true, true),
            (r"(?:a|ab)+?", true, true),
            (r"(?:a|ab)*", true, true),
            (r"(?:a|ab){2}", true, true),
            (r"(?:a|ab){1,2}b", true, true),
            (r"(?:a|ab)+b", true, true),
            (r"(?:a|ab)*?b", true, true),
            (r"(a|ab)", true, true),
            (r"(a)(b)?", true, true),
            (r"(a)|(b)", true, true),
            (r"((a)|b)", true, true),
            (r"(?<a>x)|(?<a>y)", true, true),
            (r"(?<a>x)(?<b>y)|(?<a>z)", true, true),
            (r"(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)(k)", true, true),
            (r"^", true, true),
            (r"$", true, true),
            (r"^|$", true, true),
            (r"(?m:^)", true, true),
            (r"(?m:$)", true, true),
            (r"(?m:^|$)", true, true),
            (r"(?m:^.*$)", true, true),
            (r"(?m:^.+$)", true, true),
            (r"(?s:.)", true, true),
            (r".", true, true),
            (r".+", true, true),
            (r"\b", true, true),
            (r"\B", true, true),
            (r"\b\w+\b", true, false),
            (r"\d+", true, true),
            (r"\D+", true, false),
            (r"\s+", true, true),
            (r"\S+", true, false),
            (r"\w+", true, false),
            (r"\W+", true, false),
            (r"[^a]", true, false),
            (r"[]", true, true),
            (r"[^]", true, true),
            (r"[^\s\S]", true, true),
            (r"[\d\D]", true, true),
            (r"(?i:a)b", true, true),
            (r"(?-i:a)b", true, false),
            (r"(?i:[a-z])", true, true),
            (r"(?m:^a)|(?m:b$)", true, true),
            (r"^a|^b", true, true),
            (r"^(?:a|b)$", true, true),
            (r"k|s", true, false),
            (r"[k-s]", true, false),
            (r"[\x00-\x1f]", true, true),
            (r"[\x2d\x5b\x5c\x5d\x5e]", true, true),
        ];
        let inputs: &[&str] = &[
            "",
            "a",
            "ab",
            "aab",
            "aba",
            "abb",
            "abab",
            "aaab",
            "ba",
            "xyz",
            "xyx",
            "abcdefghijk",
            "AbC aBc ABC",
            "\n",
            "\r",
            "\r\n",
            "a\nb\n",
            "a\rb\r",
            "a\r\nb\r\n",
            "a\u{2028}b\u{2029}c",
            "abc_123 !@# \t\r\n\x0b\x0c",
            "café É é 😀 😀😀",
            "k K \u{212a} s S \u{017f}",
            "-[\\]^",
            "\0\x01\x1f ",
        ];
        let replacements: &[&str] = &[
            "",
            "#",
            "$$",
            "$&",
            "$`",
            "$'",
            "[$1:$2]",
            "$0-$00-$01-$02-$10-$11-$12-$99",
            "$<a>-$<b>-$<missing>-$<unclosed",
            "$€$",
            "abc$",
            "😀$&😀",
        ];

        let mut mismatches = Vec::new();
        for &(pat, is_re, cs) in patterns {
            let re_fast = Regex::new(pat, is_re, cs).unwrap();
            let re_vm = Regex {
                expr: Regex::new(pat, is_re, cs).unwrap().expr,
                captures: re_fast.captures,
                names: re_fast.names.clone(),
                fast: FastPlan::None,
                anchored_start: re_fast.anchored_start,
            };
            for &input in inputs {
                for &repl in replacements {
                    let got_fast = re_fast.replace(input, repl);
                    let got_vm = re_vm.replace(input, repl);
                    if got_fast != got_vm {
                        mismatches.push(format!(
                            "pat={pat:?} re={is_re} cs={cs} input={input:?} repl={repl:?} => fast={got_fast:?} vm={got_vm:?}"
                        ));
                    }
                }
            }
        }
        assert!(
            mismatches.is_empty(),
            "Found {} FastPlan vs VM mismatches:\n{}",
            mismatches.len(),
            mismatches
                .iter()
                .take(20)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );

        // 3. Verify dot, non-ASCII alternative, and empty class all compile into NativeAscii.
        for pat in [r".+", r"^.* - (.*)$", r"(?:a|é)", r"[]"] {
            let re = Regex::new(pat, true, true).unwrap();
            assert!(
                matches!(re.fast, FastPlan::NativeAscii { .. }),
                "expected NativeAscii fast plan for {pat:?}"
            );
        }

        // 4. Verify FastPlan enforces expired deadlines and tight step caps.
        let expired = Instant::now() - Duration::from_secs(1);
        let big = "a".repeat(20_000);
        for (pat, is_re) in [("xyz", false), (r"\d+", true)] {
            let re = Regex::new(pat, is_re, true).unwrap();
            let mut expired_budget = Budget::new(u64::MAX, expired, Arc::default());
            assert_eq!(
                re.replace_within(&big, "Q", &mut expired_budget)
                    .unwrap_err(),
                DEADLINE_ERROR,
                "expired deadline must fail on FastPlan ({pat:?})"
            );
            let mut tiny_budget =
                Budget::new(5, Instant::now() + Duration::from_secs(60), Arc::default());
            assert_eq!(
                re.replace_within(&big, "Q", &mut tiny_budget).unwrap_err(),
                STEP_LIMIT_ERROR,
                "tight step cap must fail on FastPlan ({pat:?})"
            );
            assert_eq!(tiny_budget.steps(), 5);
        }

        // 5. Verify append_utf8 scales linearly (not O(N^2)) when UTF-8 bytes > 32 MiB while UTF-16 units < 32M.
        let mut cjk = "音".repeat(11_500_000); // 34.5 MiB UTF-8, 11.5M UTF-16 units
        cjk.push_str(&"a".repeat(100));
        let re_a = Regex::new("a", false, true).unwrap();
        let t0 = Instant::now();
        let out = re_a.replace(&cjk, "b").unwrap();
        let elapsed_ms = t0.elapsed().as_millis();
        assert_eq!(out.len(), cjk.len());
        assert!(out.ends_with(&"b".repeat(100)));
        assert!(
            elapsed_ms < 2_000,
            "append_utf8 regressed to quadratic: {elapsed_ms} ms"
        );
    }

    #[test]
    #[ignore = "benchmark: js_regex hot paths"]
    fn bench_js_regex_hot_paths() {
        let titles: Vec<String> = (0..10_000)
            .map(|i| {
                format!(
                    "{:02} - Symphony No. {} in D Minor (feat. Artist {:03}) (2024 Remaster)",
                    (i % 20) + 1,
                    i,
                    i % 200
                )
            })
            .collect();
        let long_a = "a".repeat(32_768);
        let cases: &[(&str, &str, bool, bool, &str, bool)] = &[
            ("literal_10k", "(2024 Remaster)", false, true, "", false),
            ("literal_ci_10k", "(2024 remaster)", false, false, "", false),
            ("anchored_prefix_10k", r"^\d+\s*-\s*", true, true, "", false),
            (
                "suffix_regex_10k",
                r"\s*\(\d{4}\s*Remaster\)$",
                true,
                true,
                "",
                false,
            ),
            (
                "alt_ci_10k",
                r"feat\.|ft\.|featuring",
                true,
                false,
                "with",
                false,
            ),
            ("dot_strip_10k", r"^.* - ", true, true, "", false),
            ("dot_capture_10k", r"^.* - (.*)$", true, true, "$1", false),
            ("repeat_32k", "a+", true, true, "#", true),
        ];
        println!("\n=== JS_REGEX BENCHMARK ===");
        for &(name, pat, is_re, cs, repl, single_long) in cases {
            let re = Regex::new(pat, is_re, cs).unwrap();
            let mut budget = Budget::for_batch(Arc::default());
            let t0 = Instant::now();
            if single_long {
                for _ in 0..10 {
                    let out = re.replace_within(&long_a, repl, &mut budget).unwrap();
                    std::hint::black_box(out);
                }
            } else {
                for title in &titles {
                    let out = re.replace_within(title, repl, &mut budget).unwrap();
                    std::hint::black_box(out);
                }
            }
            let us = t0.elapsed().as_micros();
            if name.starts_with("dot_") {
                let mut re_vm = Regex::new(pat, is_re, cs).unwrap();
                re_vm.fast = FastPlan::None;
                let mut vm_budget = Budget::for_batch(Arc::default());
                let t1 = Instant::now();
                for title in &titles {
                    let out = re_vm.replace_within(title, repl, &mut vm_budget).unwrap();
                    std::hint::black_box(out);
                }
                let vm_us = t1.elapsed().as_micros();
                println!(
                    "{name}: {us} us vs vm={vm_us} us ({:.1}x, steps={})",
                    vm_us as f64 / us.max(1) as f64,
                    budget.steps()
                );
            } else {
                println!("{name}: {us} us (steps={})", budget.steps());
            }
        }
    }

    #[test]
    fn anchored_dot_split_matches_vm_on_adversarial_cases() {
        let patterns = [
            (r"^.* - (.*)$", true, "$1"),
            (r"^.*? - (.*)$", true, "$1"),
            (r"^(.*) - (.*)$", true, "$2 / $1 / $& / $$ / $` / $'"),
            (r"^(.*?) - (.*?)$", true, "$1|$2"),
            (r"^(.*) - (.*?)$", true, "$1|$2"),
            (r"^(?<a>.*) - (?<b>.*)$", true, "$<b>::$<a>"),
            (r"^.* - ", true, ""),
            (r"^.*? - ", true, "X"),
            (r"^(.*?) - ", true, "[$1]"),
            (r"^(.*) - ", true, "[$1]"),
            (r"^.*-", true, "Z"),
            (r"^.*?-", true, "Z"),
            (r"^(?:.*) - (?:.*)$", true, "MATCH"),
            (r"^.* - (.*)$", false, "$1"),
            (r"^(.*)\n(.*)$", true, "$2|$1"),
        ];
        let inputs = [
            "",
            " - ",
            "a - b",
            "a - b - c",
            " - a - b - ",
            "no delimiter here",
            "Artist - Title\nLine2 - More",
            "Artist - Title\rLine2 - More",
            "Artist - Title\u{2028}Line2 - More",
            "Artist - Title\u{2029}Line2 - More",
            "🎵 Artist - 日本語 - 🎶 Title",
            "---",
            "-",
            "foo-bar-baz",
            "A - B",
            "a - b",
        ];
        for (pat, cs, repl) in patterns {
            let re_fast = Regex::new(pat, true, cs).unwrap();
            let mut re_vm = Regex::new(pat, true, cs).unwrap();
            re_vm.fast = FastPlan::None;
            for input in inputs {
                let fast = re_fast.replace(input, repl).unwrap();
                let vm = re_vm.replace(input, repl).unwrap();
                assert_eq!(
                    fast, vm,
                    "AnchoredDotSplit mismatch on pat={pat:?} cs={cs} repl={repl:?} input={input:?}"
                );
            }
        }
    }
}
