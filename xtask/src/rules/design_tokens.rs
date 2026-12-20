//! Rule 9: every size, spacing, type size and colour in production UI code comes from
//! the design-token source (`rv_core` tokens projected by `rv_ui_kit::theme`).
//!
//! * `text_size(px(<literal>))` / `text_size(rems(<literal>))` is always rejected: use
//!   `rv_ui_kit::theme::metrics::FONT_SIZE_*`.
//! * Any other `px(<literal>)` / `rems(<literal>)` is rejected unless the literal is `0` or
//!   a `±1` hairline, or it initialises a named `const` / `static` item (a token definition in
//!   `rv_ui_kit::theme::metrics`, or a component-specific layout dimension declared next to its
//!   component).
//! * Raw colour constructors (`rgb(`, `rgba(`, `hsla(`, `hsl(`, `white()`, `black()`) are
//!   rejected everywhere except
//!   `crates/rv-ui-kit/src/theme.rs`, which projects `rv_core::ThemeTokens` onto GPUI.
//!   `transparent_black()` stays allowed: it is the absence of a colour, not a colour.
//! * Numeric-literal `Duration::from_*(<literal>)` arguments to `Animation::new`,
//!   `Transition::new`, `Spring::new`, `ShimmerText::duration`, `.duration` and
//!   `with_animation` are rejected outside `crates/rv-ui-kit/src/motion.rs`.
//! * In `crates/rv-ui-kit/src/theme.rs`, scalable metrics (`FONT_SIZE_*`, `LINE_HEIGHT_*`,
//!   `SPACE_*`, `CONTROL_H_*`, `ICON_SIZE_*`) must be `Rems` (`rem_tokens!` / `rems(...)`).
//!   Defining them as `Pixels` — inside `pixel_tokens!(...)` or as `const NAME: Pixels` —
//!   is rejected. `RADIUS_*` and `MOTION_SLIDE_*` may stay `Pixels`.
//! * `.agents/skills/ui-component-primitives/SKILL.md` and its `.claude` mirror must both
//!   exist and stay byte-identical.
//!
//! Anything left on purpose is listed in [`TOKEN_EXCEPTION_CAPS`] under a zero-growth cap.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use proc_macro2::{Delimiter, TokenStream, TokenTree};

use super::ui_roots::{KIT_COMPONENTS_DIR, THEME_FILE, production_files, ui_source_roots};
use crate::Report;
use crate::token::{Source, Sources, ident, punct};

const COLOR_FUNCTIONS: &[&str] = &["rgb", "rgba", "hsla", "hsl", "white", "black"];
const SIZE_FUNCTIONS: &[&str] = &["px", "rems"];

/// The only module allowed to define motion timings.
const MOTION_FILE: &str = "crates/rv-ui-kit/src/motion.rs";

/// The mandatory UI component/design-primitive skill and its checked-in mirror.
const SKILL_FILE: &str = ".agents/skills/ui-component-primitives/SKILL.md";
const SKILL_MIRROR: &str = ".claude/skills/ui-component-primitives/SKILL.md";

/// Verified zero-growth caps; never raise counts or omit the domain rationale.
///
/// Empty on purpose: every former literal now resolves to a token or a named component
/// constant. A future entry must read `[DOMAIN_EXCEPTION] <why no token can express it>`.
const TOKEN_EXCEPTION_CAPS: &[(&str, usize, &str)] = &[];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    TypeSize,
    Size,
    Color,
    Motion,
    TailwindSpacing,
    TailwindRadius,
}

impl Kind {
    fn guidance(self) -> &'static str {
        match self {
            Self::TypeSize => {
                "raw type size; use `rv_ui_kit::theme::metrics::FONT_SIZE_*` (type scale in `rv_core::tokens`)"
            }
            Self::Size => {
                "raw size/spacing literal; use `rv_ui_kit::theme::metrics::{SPACE_*, CONTROL_H_*, ICON_SIZE_*, RADIUS_*}` or a named component `const` (only `px(0.)` and 1 px hairlines may stay literal)"
            }
            Self::Color => {
                "raw colour; add a semantic colour to `rv_core::ThemeTokens` and read it from `MonoTheme` (only `rv_ui_kit::theme` may build colours from channels)"
            }
            Self::Motion => {
                "raw animation duration literal; use `rv_ui_kit::motion::{dur_*, delay_hover_reveal, transition_*, spring_*}` (only `rv_ui_kit::motion` defines timings)"
            }
            Self::TailwindSpacing => {
                "raw Tailwind spacing shorthand; use `rv_ui_kit::theme::metrics::SPACE_*` (`px(metrics::SPACE_*)`, `gap(metrics::SPACE_*)`, etc.) outside `rv-ui-kit` / `rv-components`"
            }
            Self::TailwindRadius => {
                "raw Tailwind radius shorthand; use `rv_ui_kit::theme::metrics::RADIUS_*` (`.rounded(metrics::RADIUS_*)`) outside `rv-ui-kit` / `rv-components`"
            }
        }
    }
}

fn is_tailwind_spacing_shorthand(name: &str) -> bool {
    let Some((prefix, suffix)) = name.rsplit_once('_') else {
        return false;
    };
    let valid_prefix = matches!(
        prefix,
        "p" | "px"
            | "py"
            | "pt"
            | "pb"
            | "pl"
            | "pr"
            | "m"
            | "mx"
            | "my"
            | "mt"
            | "mb"
            | "ml"
            | "mr"
            | "gap"
            | "gap_x"
            | "gap_y"
    );
    if !valid_prefix {
        return false;
    }
    matches!(suffix, "0p5" | "1p5" | "2p5" | "3p5")
        || suffix.parse::<u32>().is_ok_and(|n| (1..=16).contains(&n))
}

fn is_tailwind_radius_shorthand(name: &str) -> bool {
    matches!(
        name,
        "rounded_sm" | "rounded_md" | "rounded_lg" | "rounded_xl" | "rounded_2xl" | "rounded_3xl"
    )
}

#[derive(Default, Debug)]
struct Sites {
    violations: Vec<(usize, Kind, String)>,
    hairlines: usize,
    definitions: usize,
}

#[derive(Clone, Copy)]
struct Context {
    /// Inside a `const` / `static` item initializer: a named token definition.
    in_const: bool,
    /// Inside the arguments of `.text_size(...)`.
    type_size: bool,
    /// The token projection may build colours from channels.
    color_allowed: bool,
    /// The motion module may define raw animation durations.
    motion_allowed: bool,
    /// Whether zero-arg Tailwind spacing/radius shorthands are banned (all business UI crates outside `rv-ui-kit` / `rv-components`).
    ban_tailwind_shorthands: bool,
    /// Inside an animation/motion constructor's arguments.
    motion: bool,
}

fn paren(token: Option<&TokenTree>) -> Option<&proc_macro2::Group> {
    match token {
        Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Parenthesis => Some(group),
        _ => None,
    }
}

/// A token run that is exactly a (possibly negated) numeric literal.
fn numeric_literal(tokens: &[TokenTree]) -> Option<(f64, String)> {
    let (negative, literal) = match tokens {
        [TokenTree::Literal(literal)] => (false, literal),
        [minus, TokenTree::Literal(literal)] if punct(minus, '-') => (true, literal),
        _ => return None,
    };
    let text = literal.to_string();
    let digits = text
        .replace('_', "")
        .trim_end_matches("f32")
        .trim_end_matches("f64")
        .to_owned();
    let value: f64 = digits.parse().ok()?;
    Some((
        if negative { -value } else { value },
        format!("{}{text}", if negative { "-" } else { "" }),
    ))
}

/// Literal values a size call resolves to: its sole argument, or every branch value of a
/// conditional such as `px(if compact { 44. } else { 80. })`. Arithmetic on non-literal
/// operands (`px(width - 56.)`) is a computed size and is not reported.
fn size_literals(args: &proc_macro2::Group, found: &mut Vec<(f64, String)>) {
    let tokens: Vec<_> = args.stream().into_iter().collect();
    if let Some(literal) = numeric_literal(&tokens) {
        found.push(literal);
        return;
    }
    fn branches(tokens: &[TokenTree], found: &mut Vec<(f64, String)>) {
        for token in tokens {
            if let TokenTree::Group(group) = token {
                let inner: Vec<_> = group.stream().into_iter().collect();
                match (group.delimiter(), numeric_literal(&inner)) {
                    (Delimiter::Brace, Some(literal)) => found.push(literal),
                    (Delimiter::Brace, None) => branches(&inner, found),
                    _ => {}
                }
            }
        }
    }
    if tokens.first().is_some_and(|token| ident(token, "if")) {
        branches(&tokens, found);
    }
}

/// Length of a `const NAME ... = <init>;` / `static NAME ... = <init>;` item starting at `i`,
/// counted up to (and including) its `;`, or `None` when `i` is not such an item.
fn const_item_len(tokens: &[TokenTree], i: usize) -> Option<usize> {
    if !(ident(&tokens[i], "const") || ident(&tokens[i], "static")) {
        return None;
    }
    // `*const T` pointer types and `<const N: usize>` generics are not items.
    if i > 0 && (punct(&tokens[i - 1], '*') || punct(&tokens[i - 1], '<')) {
        return None;
    }
    let mut j = i + 1;
    if tokens.get(j).is_some_and(|token| ident(token, "mut")) {
        j += 1;
    }
    match tokens.get(j) {
        Some(TokenTree::Ident(name))
            if !["fn", "unsafe", "extern", "async", "move"]
                .iter()
                .any(|keyword| name == keyword) => {}
        _ => return None,
    }
    let end = tokens[j..].iter().position(|token| punct(token, ';'))?;
    let eq = tokens[j..j + end]
        .iter()
        .position(|token| punct(token, '='))?;
    (eq > 0).then_some(j + end - i + 1)
}

/// A `Duration::from_*(<numeric literal>)` call starting at `i`, rendered for the report.
fn duration_literal(tokens: &[TokenTree], i: usize) -> Option<String> {
    if !ident(&tokens[i], "Duration")
        || !tokens.get(i + 1).is_some_and(|token| punct(token, ':'))
        || !tokens.get(i + 2).is_some_and(|token| punct(token, ':'))
    {
        return None;
    }
    let Some(TokenTree::Ident(factory)) = tokens.get(i + 3) else {
        return None;
    };
    if !factory.to_string().starts_with("from_") {
        return None;
    }
    let inner: Vec<_> = paren(tokens.get(i + 4))?.stream().into_iter().collect();
    let (_, text) = numeric_literal(&inner)?;
    Some(format!("Duration::{factory}({text})"))
}

/// Whether the parenthesised group at `group` belongs to an animation/motion constructor.
fn is_motion_call(tokens: &[TokenTree], group: usize) -> bool {
    if group == 0 {
        return false;
    }
    let Some(TokenTree::Ident(callee)) = tokens.get(group - 1) else {
        return false;
    };
    if callee == "duration" {
        return group >= 3
            && (punct(&tokens[group - 2], '.')
                || (punct(&tokens[group - 2], ':') && punct(&tokens[group - 3], ':')));
    }
    if callee == "with_animation" {
        return group >= 2 && punct(&tokens[group - 2], '.');
    }
    callee == "new"
        && group >= 4
        && punct(&tokens[group - 2], ':')
        && punct(&tokens[group - 3], ':')
        && matches!(tokens.get(group - 4), Some(TokenTree::Ident(kind)) if kind == "Animation" || kind == "Transition" || kind == "Spring")
}

fn scan_stream(stream: TokenStream, context: Context, sites: &mut Sites) {
    let tokens: Vec<_> = stream.into_iter().collect();
    let mut const_until = 0;
    for (i, token) in tokens.iter().enumerate() {
        if i >= const_until
            && let Some(len) = const_item_len(&tokens, i)
        {
            const_until = i + len;
        }
        let context = Context {
            in_const: context.in_const || i < const_until,
            ..context
        };
        let TokenTree::Ident(name) = token else {
            if let TokenTree::Group(group) = token {
                let text_size_args = group.delimiter() == Delimiter::Parenthesis
                    && i >= 2
                    && punct(&tokens[i - 2], '.')
                    && ident(&tokens[i - 1], "text_size");
                let motion_args =
                    group.delimiter() == Delimiter::Parenthesis && is_motion_call(&tokens, i);
                let context = Context {
                    type_size: context.type_size || text_size_args,
                    motion: context.motion || motion_args,
                    ..context
                };
                scan_stream(group.stream(), context, sites);
            }
            continue;
        };
        if context.motion
            && !context.motion_allowed
            && let Some(text) = duration_literal(&tokens, i)
        {
            sites
                .violations
                .push((name.span().start().line, Kind::Motion, text));
        }
        let method = i > 0 && punct(&tokens[i - 1], '.');
        let Some(args) = paren(tokens.get(i + 1)) else {
            continue;
        };
        if method {
            if context.ban_tailwind_shorthands && args.stream().is_empty() {
                let name_str = name.to_string();
                let line = name.span().start().line;
                if is_tailwind_spacing_shorthand(&name_str) {
                    sites
                        .violations
                        .push((line, Kind::TailwindSpacing, format!(".{name_str}()")));
                } else if is_tailwind_radius_shorthand(&name_str) {
                    sites
                        .violations
                        .push((line, Kind::TailwindRadius, format!(".{name_str}()")));
                }
            }
            continue;
        }
        let line = name.span().start().line;
        if COLOR_FUNCTIONS.iter().any(|function| name == function) {
            if !context.color_allowed {
                sites
                    .violations
                    .push((line, Kind::Color, format!("{name}(…)")));
            }
            continue;
        }
        if !SIZE_FUNCTIONS.iter().any(|function| name == function) {
            continue;
        }
        let mut literals = Vec::new();
        size_literals(args, &mut literals);
        for (value, text) in literals {
            if context.in_const {
                sites.definitions += 1;
            } else if context.type_size {
                sites
                    .violations
                    .push((line, Kind::TypeSize, format!("text_size({name}({text}))")));
            } else if value == 0.0 || (name == "px" && value.abs() == 1.0) {
                sites.hairlines += 1;
            } else {
                sites
                    .violations
                    .push((line, Kind::Size, format!("{name}({text})")));
            }
        }
    }
}

/// Scalable UI metrics. These share `window.rem_size()` and must not be frozen as `Pixels`.
const SCALABLE_PREFIXES: &[&str] = &[
    "FONT_SIZE_",
    "LINE_HEIGHT_",
    "SPACE_",
    "CONTROL_H_",
    "ICON_SIZE_",
];

fn is_scalable_metric(name: &str) -> bool {
    SCALABLE_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

fn scalable_pixels_message(name: &str) -> String {
    format!(
        "scalable UI token {name} in rv-ui-kit/src/theme.rs must use Rems (rem_tokens!), not Pixels, so UiFontSize / window.rem_size() scales the entire app on one zoom axis"
    )
}

/// `const` / `static` item at `i` whose name is a scalable metric and whose type is `Pixels`.
fn scalable_pixels_const(tokens: &[TokenTree], i: usize) -> Option<(usize, String)> {
    let len = const_item_len(tokens, i)?;
    let mut name_at = i + 1;
    if tokens.get(name_at).is_some_and(|token| ident(token, "mut")) {
        name_at += 1;
    }
    let TokenTree::Ident(name) = &tokens[name_at] else {
        return None;
    };
    let name_text = name.to_string();
    if !is_scalable_metric(&name_text) {
        return None;
    }
    let item = &tokens[i..i + len];
    let eq = item.iter().position(|token| punct(token, '='))?;
    let colon = item.iter().position(|token| punct(token, ':'))?;
    if colon >= eq {
        return None;
    }
    let typed_pixels = item[colon + 1..eq]
        .iter()
        .any(|token| ident(token, "Pixels"));
    typed_pixels.then_some((name.span().start().line, name_text))
}

fn collect_pixel_macro_names(group: &proc_macro2::Group, found: &mut Vec<(usize, String)>) {
    for token in group.stream() {
        match token {
            TokenTree::Ident(name) => {
                let name_text = name.to_string();
                if is_scalable_metric(&name_text) {
                    found.push((name.span().start().line, name_text));
                }
            }
            TokenTree::Group(inner) => collect_pixel_macro_names(&inner, found),
            _ => {}
        }
    }
}

/// Scalable metric names defined as `Pixels` in `theme.rs`: either listed in `pixel_tokens!(...)`
/// or declared `const NAME: Pixels = ...` (including `gpui_kit::Pixels`).
fn scalable_pixel_tokens(stream: TokenStream) -> Vec<(usize, String)> {
    fn walk(tokens: &[TokenTree], found: &mut Vec<(usize, String)>) {
        let mut i = 0;
        while i < tokens.len() {
            if let Some(hit) = scalable_pixels_const(tokens, i) {
                found.push(hit);
            }
            if ident(&tokens[i], "pixel_tokens")
                && tokens.get(i + 1).is_some_and(|token| punct(token, '!'))
                && let Some(TokenTree::Group(group)) = tokens.get(i + 2)
            {
                collect_pixel_macro_names(group, found);
                i += 3;
                continue;
            }
            if let TokenTree::Group(group) = &tokens[i] {
                let inner: Vec<_> = group.stream().into_iter().collect();
                walk(&inner, found);
            }
            i += 1;
        }
    }
    let tokens: Vec<_> = stream.into_iter().collect();
    let mut found = Vec::new();
    walk(&tokens, &mut found);
    found.sort_by(|left, right| left.0.cmp(&right.0).then(left.1.cmp(&right.1)));
    found.dedup();
    found
}

fn scan(
    source: &Source,
    color_allowed: bool,
    motion_allowed: bool,
    ban_tailwind_shorthands: bool,
) -> Sites {
    let mut sites = Sites::default();
    let context = Context {
        in_const: false,
        type_size: false,
        color_allowed,
        motion_allowed,
        ban_tailwind_shorthands,
        motion: false,
    };
    scan_stream(source.production_tokens(), context, &mut sites);
    sites.violations.sort_by_key(|(line, _, _)| *line);
    sites
}

fn check_with_caps(sources: &Sources, caps: &[(&str, usize, &str)], report: &mut Report) {
    let root = &sources.root;
    let ui_roots = ui_source_roots(sources);
    let Some(files) = production_files(sources, &ui_roots, "missing directory", report) else {
        return;
    };
    let mut scanned = 0;
    let mut totals = [0; 2];
    let mut counts = BTreeMap::new();
    for (path, source) in files {
        scanned += 1;
        let rel = path.strip_prefix(root).unwrap_or(path);
        let in_ui_kit = rel.starts_with(KIT_COMPONENTS_DIR) || rel.starts_with("crates/rv-ui-kit/");
        let sites = scan(
            source,
            rel == Path::new(THEME_FILE),
            rel == Path::new(MOTION_FILE),
            !in_ui_kit,
        );
        if rel == Path::new(THEME_FILE) {
            for (line, name) in scalable_pixel_tokens(source.production_tokens()) {
                report.error(root, path, line, scalable_pixels_message(&name));
            }
        }
        totals[0] += sites.definitions;
        totals[1] += sites.hairlines;
        counts.insert(rel.to_owned(), sites.violations.len());
        if sites.violations.is_empty() {
            continue;
        }
        if let Some(&(_, cap, rationale)) = caps.iter().find(|(name, _, _)| rel == Path::new(name))
        {
            let count = sites.violations.len();
            if count > cap {
                let listed = sites
                    .violations
                    .iter()
                    .map(|(line, _, text)| format!("{text}@{line}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                report.error(
                    root,
                    path,
                    sites.violations[count - 1].0,
                    format!(
                        "raw design-token literal count {count} exceeds strict cap {cap} ({listed}; {rationale})"
                    ),
                );
            }
            continue;
        }
        for (line, kind, text) in &sites.violations {
            report.error(root, path, *line, format!("`{text}`: {}", kind.guidance()));
        }
    }
    let mut tracked = 0;
    for &(name, cap, _) in caps {
        let Some(&actual) = counts.get(Path::new(name)) else {
            continue;
        };
        if actual < cap {
            report.warnings.push(format!(
                "{name}: raw design-token literal count dropped to {actual} (cap={cap}); lower or remove from TOKEN_EXCEPTION_CAPS"
            ));
        } else if actual == cap {
            tracked += actual;
        }
    }
    let violations = report
        .errors
        .iter()
        .filter_map(|error| error.split_once(':'))
        .filter(|(path, _)| ui_roots.iter().any(|dir| Path::new(path).starts_with(dir)))
        .count();
    report.warnings.push(format!(
        "design tokens: {scanned} production UI file(s), {violations} raw literal violation(s), {} named size const definition(s), {} zero/hairline px site(s), {tracked} [DOMAIN_EXCEPTION] site(s) under zero-growth caps",
        totals[0], totals[1]
    ));
}

/// Both UI-skill mirrors must exist and stay byte-identical. Fixtures and `xtask`'s own
/// directory are not workspace roots, so the check only runs where `crates/rv-ui/src`
/// and the root manifest both exist.
fn check_skill_parity(root: &Path, report: &mut Report) {
    if !(root.join("Cargo.toml").is_file() && root.join("crates/rv-ui/src").is_dir()) {
        return;
    }
    let canonical = fs::read(root.join(SKILL_FILE));
    let mirror = fs::read(root.join(SKILL_MIRROR));
    match (canonical, mirror) {
        (Ok(canonical), Ok(mirror)) if canonical != mirror => report.error(
            root,
            &root.join(SKILL_MIRROR),
            1,
            format!("`{SKILL_MIRROR}` diverges from `{SKILL_FILE}`; keep both skill mirrors byte-identical"),
        ),
        (Ok(_), Ok(_)) => {}
        (Err(_), _) => report.error(
            root,
            &root.join(SKILL_FILE),
            1,
            format!("missing mandatory `{SKILL_FILE}`; read it before editing any GPUI view or component"),
        ),
        (Ok(_), Err(_)) => report.error(
            root,
            &root.join(SKILL_MIRROR),
            1,
            format!("missing mandatory mirror `{SKILL_MIRROR}` of `{SKILL_FILE}`"),
        ),
    }
}

pub(crate) fn check(sources: &Sources, report: &mut Report) {
    check_with_caps(sources, TOKEN_EXCEPTION_CAPS, report);
    check_skill_parity(&sources.root, report);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::tests::Fixture;

    fn report_with(fixtures: &[(&str, &str)], caps: &[(&str, usize, &str)]) -> Report {
        let (_fixture, sources) = Fixture::ui_sources(fixtures);
        let mut report = Report::default();
        check_with_caps(&sources, caps, &mut report);
        report
    }

    fn report_for(fixtures: &[(&str, &str)]) -> Report {
        report_with(fixtures, TOKEN_EXCEPTION_CAPS)
    }

    fn sites(text: &str) -> Sites {
        scan(
            &Source::parse(text).expect("valid Rust tokens"),
            false,
            false,
            true,
        )
    }

    #[test]
    fn raw_pixel_literal_in_plugin_source_is_rejected() {
        let report = report_for(&[
            (
                "crates/plugins/demo/src/view.rs",
                "fn view() { div().px(px(12.)); }",
            ),
            (
                "crates/rv-ui-kit/src/theme.rs",
                "fn theme() { rgb(0x121216); }",
            ),
        ]);
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert!(report.errors[0].starts_with("crates/plugins/demo/src/view.rs:1: `px(12.)`"));
        assert!(report.warnings[0].contains("2 production UI file(s), 1 raw literal violation(s)"));
    }

    const BAD: &str = r#"fn bad(theme: MonoTheme) {
    div().text_size(px(12.));
    div().text_size(gpui_kit::px(12.5)).line_height(px(18.));
    div().px(px(12.)).gap(px(6.)).h(px(28.)).w(gpui_kit::px(320.));
    div().top(px(-4.)).text_size(rems(0.875));
    div().bg(gpui_kit::rgb(0x121216)).border_color(rgba(0x00000080));
    div().bg(hsla(0., 0., 0., 0.55));
    div().size(px(12_f32)).line_height(rems(1.25));
    div().w(px(if compact { 44. } else { 80. })).text_size(px(if icon { 13.5 } else { 13. }));
    div().text_color(gpui_kit::component::white()).bg(black().opacity(0.4));
    TextStyleRefinement { font_size: Some(px(11.).into()), ..Default::default() };
}
"#;

    const CLEAN: &str = r#"use rv_ui_kit::theme::metrics;
// px(13.) text_size(px(12.)) rgb(0xffffff) in a comment
/// `hsla(0., 0., 0., 0.)` in docs
pub const DIALOG_WIDTH: Pixels = px(520.);
pub(crate) static POPOVER_MAX: Pixels = gpui_kit::px(360.);
const WINDOW: Size<Pixels> = size(px(1280.), px(820.));
impl Card { const GAP: Pixels = px(18.); }
fn ok(theme: MonoTheme, height: f32) {
    let _ = "px(13.) rgb(0x000000)";
    div()
        .text_size(metrics::FONT_SIZE_SM)
        .px(metrics::SPACE_12)
        .h(px(height))
        .w(px(theme.radius_sm))
        .min_w(px(0.))
        .border_b(px(1.))
        .mt(px(-1.))
        .bg(theme.bg_elev.opacity(0.5))
        .border_color(gpui_kit::transparent_black())
        .max_w(px(width - 56.))
        .w(px(if compact { 0. } else { 1. }))
        .flex_basis(px(0.0));
    color.rgb().to_hsla().white();
}
#[cfg(test)]
mod tests {
    fn fixture() { div().text_size(px(12.)).bg(gpui_kit::rgb(0x121216)); }
}
"#;

    #[test]
    fn raw_type_sizes_sizes_and_colours_report_exact_lines() {
        let report = report_for(&[("crates/rv-ui/src/pane.rs", BAD)]);
        let expected = [
            (2, "text_size(px(12.))", "FONT_SIZE_"),
            (3, "text_size(px(12.5))", "FONT_SIZE_"),
            (3, "px(18.)", "SPACE_"),
            (4, "px(12.)", "SPACE_"),
            (4, "px(6.)", "SPACE_"),
            (4, "px(28.)", "SPACE_"),
            (4, "px(320.)", "SPACE_"),
            (5, "px(-4.)", "SPACE_"),
            (5, "text_size(rems(0.875))", "FONT_SIZE_"),
            (6, "rgb(…)", "ThemeTokens"),
            (6, "rgba(…)", "ThemeTokens"),
            (7, "hsla(…)", "ThemeTokens"),
            (8, "px(12_f32)", "SPACE_"),
            (8, "rems(1.25)", "SPACE_"),
            (9, "px(44.)", "SPACE_"),
            (9, "px(80.)", "SPACE_"),
            (9, "text_size(px(13.5))", "FONT_SIZE_"),
            (9, "text_size(px(13.))", "FONT_SIZE_"),
            (10, "white(…)", "ThemeTokens"),
            (10, "black(…)", "ThemeTokens"),
            (11, "px(11.)", "SPACE_"),
        ];
        assert_eq!(report.errors.len(), expected.len(), "{:#?}", report.errors);
        for (line, text, guidance) in expected {
            assert!(
                report.errors.iter().any(|error| error
                    .starts_with(&format!("crates/rv-ui/src/pane.rs:{line}: `{text}`"))
                    && error.contains(guidance)),
                "{line} {text}: {:#?}",
                report.errors
            );
        }
        assert!(
            report.warnings[0].contains("21 raw literal violation(s)"),
            "{:?}",
            report.warnings
        );
    }

    #[test]
    fn tokens_named_consts_hairlines_comments_and_tests_are_clean() {
        let report = report_for(&[("crates/rv-ui/src/pane.rs", CLEAN)]);
        assert!(report.errors.is_empty(), "{:#?}", report.errors);
        assert_eq!(
            report.warnings,
            [
                "design tokens: 1 production UI file(s), 0 raw literal violation(s), 5 named size const definition(s), 6 zero/hairline px site(s), 0 [DOMAIN_EXCEPTION] site(s) under zero-growth caps"
            ]
        );
        let found = sites(CLEAN);
        assert_eq!((found.definitions, found.hairlines), (5, 6));
    }

    #[test]
    fn theme_projection_may_build_colours_but_not_raw_sizes() {
        let theme = "pub fn rgba_to_hsla() -> Hsla { hsla(0., 0., 0.5, 1.) }\n\
                     fn overlay() { gpui_kit::rgb(0x000000); }\n\
                     fn font(theme: &mut Theme) { theme.font_size = px(13.); }\n";
        let report = report_for(&[("crates/rv-ui-kit/src/theme.rs", theme)]);
        assert_eq!(report.errors.len(), 1, "{:#?}", report.errors);
        assert!(report.errors[0].starts_with("crates/rv-ui-kit/src/theme.rs:3: `px(13.)`"));
        // Components are Layer-2 consumers of tokens, not a token source.
        let report = report_for(&[("crates/rv-components/src/modal_dialog.rs", theme)]);
        assert_eq!(report.errors.len(), 3, "{:#?}", report.errors);
    }

    #[test]
    fn test_only_files_and_cfg_test_items_are_out_of_scope() {
        for path in [
            "crates/rv-ui/src/tests.rs",
            "crates/rv-ui/src/theme_tests.rs",
            "crates/rv-ui/src/tests/fixture.rs",
            "crates/rv-ui/src/test_support.rs",
            "crates/rv-ui/src/ui_tree_audit.rs",
            "crates/rv-ui/tests/rendering.rs",
            "crates/rv-ui/examples/playground.rs",
        ] {
            assert!(
                report_for(&[(path, BAD)]).errors.is_empty(),
                "{path} should be out of scope"
            );
        }
        let mixed = format!("#[cfg(test)]\n{BAD}fn live() {{ div().w(px(7.)); }}\n");
        let report = report_for(&[("crates/rv-ui/src/pane.rs", &mixed)]);
        assert_eq!(report.errors.len(), 1, "{:#?}", report.errors);
        assert!(report.errors[0].starts_with("crates/rv-ui/src/pane.rs:14: `px(7.)`"));
    }

    #[test]
    fn const_detection_does_not_whitelist_lets_pointers_generics_or_const_fns() {
        for code in [
            "const fn width() -> Pixels { px(12.) }",
            "fn f() { let width: *const Pixels = px(12.); }",
            "fn f<const N: usize>() { div().w(px(12.)); }",
            "const WIDTH: Pixels = metrics::SPACE_8; fn f() { div().w(px(12.)); }",
            "fn f() { const { 1 }; div().w(px(12.)); }",
        ] {
            assert_eq!(sites(code).violations.len(), 1, "{code}");
        }
        for code in [
            "const WIDTH: Pixels = px(12.);",
            "pub(crate) const WIDTH: Pixels = px(12.);",
            "static mut WIDTH: Pixels = px(12.);",
            "fn f() { const LOCAL: Pixels = px(12.); div().w(LOCAL); }",
            "const POINT: Point<Pixels> = point(px(12.), px(-8.));",
        ] {
            let found = sites(code);
            assert!(found.violations.is_empty(), "{code}: {found:?}");
            assert!(found.definitions >= 1, "{code}");
        }
    }

    #[test]
    fn literal_forms_and_non_literal_arguments() {
        for (code, violations, hairlines) in [
            ("px(0.)", 0, 1),
            ("px(0)", 0, 1),
            ("px(0.0f32)", 0, 1),
            ("px(1.)", 0, 1),
            ("px(-1.)", 0, 1),
            ("rems(0.)", 0, 1),
            ("rems(1.)", 1, 0),
            ("px(0.5)", 1, 0),
            ("px(1.5)", 1, 0),
            ("px(2.)", 1, 0),
            ("px(1_000.)", 1, 0),
            ("px(value)", 0, 0),
            ("px(value * 2.)", 0, 0),
            ("px(2. * value)", 0, 0),
            ("px(-value)", 0, 0),
            ("div().text_size(px(size))", 0, 0),
            ("div().text_size(px(1.))", 1, 0),
            ("div().px(SPACE)", 0, 0),
            ("node.px(12.)", 0, 0),
            ("px(if a { 4. } else if b { 6. } else { 0. })", 2, 1),
            ("px(match a { _ => 4. })", 0, 0),
            ("px({ 4. })", 0, 0),
            ("div().text_size(px(if a { size } else { 12. }))", 1, 0),
        ] {
            let found = sites(code);
            assert_eq!(
                (found.violations.len(), found.hairlines),
                (violations, hairlines),
                "{code}: {found:?}"
            );
        }
    }

    #[test]
    fn exception_caps_hold_at_baseline_fail_on_growth_and_warn_when_reduced() {
        let caps: &[(&str, usize, &str)] = &[(
            "crates/rv-ui/src/viewer.rs",
            2,
            "[DOMAIN_EXCEPTION] synthetic fixture",
        )];
        let two = "fn f() { div().w(px(7.)).h(px(9.)); }";
        let baseline = report_with(&[("crates/rv-ui/src/viewer.rs", two)], caps);
        assert!(baseline.errors.is_empty(), "{:#?}", baseline.errors);
        assert!(
            baseline.warnings[0].contains("2 [DOMAIN_EXCEPTION] site(s)"),
            "{:?}",
            baseline.warnings
        );
        let grown = report_with(
            &[(
                "crates/rv-ui/src/viewer.rs",
                "fn f() { div().w(px(7.)).h(px(9.));\n div().gap(px(3.)); }",
            )],
            caps,
        );
        assert_eq!(grown.errors.len(), 1, "{:#?}", grown.errors);
        assert!(
            grown.errors[0].starts_with("crates/rv-ui/src/viewer.rs:2: raw design-token literal count 3 exceeds strict cap 2")
                && grown.errors[0].contains("[DOMAIN_EXCEPTION]"),
            "{:?}",
            grown.errors
        );
        let reduced = report_with(
            &[("crates/rv-ui/src/viewer.rs", "fn f() { div().w(px(7.)); }")],
            caps,
        );
        assert!(reduced.errors.is_empty());
        assert!(reduced.warnings[0].contains("count dropped to 1 (cap=2)"));
        // The live table only ever holds documented, non-empty caps.
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root");
        let ui_roots = ui_source_roots(&Sources::read(root, &Default::default()));
        for &(path, cap, rationale) in TOKEN_EXCEPTION_CAPS {
            assert!(
                ui_roots.iter().any(|dir| Path::new(path).starts_with(dir)) && cap > 0,
                "{path}"
            );
            assert!(rationale.starts_with("[DOMAIN_EXCEPTION]"), "{path}");
        }
    }

    const MOTION_BAD: &str = r#"fn bad(cx: App) {
    let _ = Animation::new(Duration::from_millis(150));
    let _ = Transition::new(Duration::from_secs(2));
    let _ = Spring::new(Duration::from_secs_f32(0.2));
    let _ = ShimmerText::new("x").duration(Duration::from_millis(1400));
    row.with_animation("id", Animation::new(Duration::from_micros(1500)), |d, t| d);
    let _ = Animation::new(Duration::from_nanos(5));
}
"#;

    #[test]
    fn raw_animation_duration_literals_are_rejected_outside_motion() {
        let report = report_for(&[("crates/plugins/demo/src/view.rs", MOTION_BAD)]);
        assert_eq!(report.errors.len(), 6, "{:#?}", report.errors);
        for (line, text) in [
            (2, "Duration::from_millis(150)"),
            (3, "Duration::from_secs(2)"),
            (4, "Duration::from_secs_f32(0.2)"),
            (5, "Duration::from_millis(1400)"),
            (6, "Duration::from_micros(1500)"),
            (7, "Duration::from_nanos(5)"),
        ] {
            assert!(
                report.errors.iter().any(|error| error
                    .starts_with(&format!("crates/plugins/demo/src/view.rs:{line}: `{text}`"))
                    && error.contains("rv_ui_kit::motion")),
                "{line}: {:#?}",
                report.errors
            );
        }
        // `motion.rs` is where timings are defined.
        assert!(
            report_for(&[("crates/rv-ui-kit/src/motion.rs", MOTION_BAD)])
                .errors
                .is_empty()
        );
    }

    #[test]
    fn computed_motion_durations_and_non_animation_timers_stay_clean() {
        let code = r#"fn f(cycle_secs: f32, cx: App) {
    row.with_animation("m", Animation::new(Duration::from_secs_f32(cycle_secs)).repeat(), |d, t| d);
    cx.background_executor().timer(Duration::from_millis(300));
    tokio::time::sleep(Duration::from_millis(50));
}
const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(200);
const COPIED_RESET_DELAY: Duration = Duration::from_millis(1400);
"#;
        let report = report_for(&[("crates/rv-components/src/marquee_text.rs", code)]);
        assert!(report.errors.is_empty(), "{:#?}", report.errors);
    }

    #[test]
    fn theme_scalable_metrics_reject_pixels_and_accept_rems() {
        let names = [
            "FONT_SIZE_MD",
            "SPACE_8",
            "CONTROL_H_MD",
            "LINE_HEIGHT_SM",
            "ICON_SIZE_SM",
        ];
        let bad_macro = "\
pixel_tokens!(
    FONT_SIZE_MD,
    SPACE_8,
    CONTROL_H_MD,
    LINE_HEIGHT_SM,
    ICON_SIZE_SM,
);
";
        let macro_report = report_for(&[("crates/rv-ui-kit/src/theme.rs", bad_macro)]);
        assert_eq!(
            macro_report.errors.len(),
            names.len(),
            "{:#?}",
            macro_report.errors
        );
        for name in names {
            assert!(
                macro_report.errors.iter().any(|error| {
                    error.starts_with("crates/rv-ui-kit/src/theme.rs:")
                        && error.contains(&scalable_pixels_message(name))
                }),
                "{name}: {:#?}",
                macro_report.errors
            );
        }

        let bad_const = "pub const FONT_SIZE_MD: Pixels = px(13.);\n\
pub const SPACE_8: Pixels = px(8.);\n\
pub const CONTROL_H_MD: Pixels = px(28.);\n\
pub const LINE_HEIGHT_SM: Pixels = px(16.);\n\
pub const ICON_SIZE_SM: Pixels = px(14.);\n";
        let const_report = report_for(&[("crates/rv-ui-kit/src/theme.rs", bad_const)]);
        assert_eq!(
            const_report.errors.len(),
            names.len(),
            "{:#?}",
            const_report.errors
        );
        for name in names {
            assert!(
                const_report.errors.iter().any(|error| {
                    error.starts_with("crates/rv-ui-kit/src/theme.rs:")
                        && error.contains(&scalable_pixels_message(name))
                }),
                "{name}: {:#?}",
                const_report.errors
            );
        }
        // A named const is not a raw-literal hit; the failure is the `Pixels` type itself.
        assert!(
            const_report
                .errors
                .iter()
                .all(|error| error.contains("must use Rems")),
            "{:#?}",
            const_report.errors
        );

        let good = "\
rem_tokens!(
    FONT_SIZE_MD,
    SPACE_8,
    CONTROL_H_MD,
    LINE_HEIGHT_SM,
    ICON_SIZE_SM,
);
pub const FONT_SIZE_MD: Rems = rems(0.8125);
pixel_tokens!(
    RADIUS_MD,
    MOTION_SLIDE_SM,
);
pub const RADIUS_MD: Pixels = px(8.);
pub const MOTION_SLIDE_SM: Pixels = px(4.);
";
        let good_report = report_for(&[("crates/rv-ui-kit/src/theme.rs", good)]);
        assert!(good_report.errors.is_empty(), "{:#?}", good_report.errors);

        // The check is theme.rs only. The same const elsewhere stays a legal named size.
        let elsewhere = report_for(&[(
            "crates/rv-ui/src/pane.rs",
            "pub const FONT_SIZE_MD: Pixels = px(13.);\n",
        )]);
        assert!(elsewhere.errors.is_empty(), "{:#?}", elsewhere.errors);
    }

    #[test]
    fn ui_component_primitives_skill_and_its_mirror_must_exist_and_match() {
        let skill = ".agents/skills/ui-component-primitives/SKILL.md";
        let mirror = ".claude/skills/ui-component-primitives/SKILL.md";
        let cases: Vec<(Vec<(&str, &str)>, Option<&str>)> = vec![
            (
                vec![("Cargo.toml", ""), (skill, "same"), (mirror, "same")],
                None,
            ),
            (
                vec![("Cargo.toml", ""), (mirror, "same")],
                Some("missing mandatory `"),
            ),
            (
                vec![("Cargo.toml", ""), (skill, "same")],
                Some("missing mandatory mirror"),
            ),
            (
                vec![("Cargo.toml", ""), (skill, "left"), (mirror, "right")],
                Some("diverges"),
            ),
        ];
        for (files, expected) in cases {
            let (_fixture, sources) = Fixture::ui_sources(&files);
            let mut report = Report::default();
            check(&sources, &mut report);
            match expected {
                None => assert!(report.errors.is_empty(), "{:?}", report.errors),
                Some(needle) => {
                    assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
                    assert!(report.errors[0].contains(needle), "{:?}", report.errors);
                }
            }
        }
    }

    #[test]
    fn raw_tailwind_spacing_and_radius_shorthands_are_rejected_in_business_crates() {
        let report = report_for(&[
            (
                "crates/plugins/demo/src/view.rs",
                "fn view() { div().p_4().gap_2().rounded_lg(); }",
            ),
            (
                "crates/rv-components/src/card.rs",
                "fn ok() { div().p_4().gap_2().rounded_lg(); }",
            ),
        ]);
        assert_eq!(report.errors.len(), 3, "{:?}", report.errors);
        assert!(report.errors[0].contains("`.p_4()`"));
        assert!(report.errors[1].contains("`.gap_2()`"));
        assert!(report.errors[2].contains("`.rounded_lg()`"));
    }

    #[test]
    fn missing_ui_directory_and_tokenization_errors_fail_closed() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let sources = Sources::read(root, &Default::default());
        let mut report = Report::default();
        check(&sources, &mut report);
        assert_eq!(report.errors, ["crates/rv-ui/src:1: missing directory"]);
        let root = root.parent().expect("workspace root");
        let sources = Sources {
            root: root.to_owned(),
            files: Err("crates/rv-ui-kit/src/probe.rs:2: cannot tokenize Rust".to_owned()),
        };
        let mut report = Report::default();
        check(&sources, &mut report);
        assert_eq!(
            report.errors,
            ["crates/rv-ui-kit/src/probe.rs:2: cannot tokenize Rust"]
        );
    }
}
