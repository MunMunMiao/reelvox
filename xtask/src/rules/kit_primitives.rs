use std::collections::BTreeSet;
use std::path::Path;

use proc_macro2::{Delimiter, TokenStream, TokenTree};

use super::ui_roots::KIT_COMPONENTS_DIR;
use crate::Report;
use crate::token::{Source, Sources, ident, punct};

/// Accessibility role -> required `gpui_kit::base` primitive(s) inside `crates/rv-components/src/`.
/// (`Splitter`, `ListBox`, and `ListBoxOption` are omitted because `gpui-base 1.0.0` does not
/// ship AccessKit roles for those elements.)
const BASE_PRIMITIVE_ROLES: &[(&str, &[&str], &str)] = &[
    ("Button", &["Button"], "gpui_kit::base::Button"),
    ("Switch", &["Switch"], "gpui_kit::base::Switch"),
    ("CheckBox", &["Checkbox"], "gpui_kit::base::Checkbox"),
    ("RadioButton", &["Radio"], "gpui_kit::base::Radio"),
    ("Slider", &["Slider"], "gpui_kit::base::Slider"),
    ("Tab", &["Tabs", "Tab"], "gpui_kit::base::{Tabs, Tab}"),
    ("TabList", &["Tabs"], "gpui_kit::base::Tabs"),
    (
        "ComboBox",
        &["Select", "Combobox"],
        "gpui_kit::base::{Select, Combobox}",
    ),
    (
        "SpinButton",
        &["NumberInput"],
        "gpui_kit::base::NumberInput",
    ),
    ("Table", &["Table"], "gpui_kit::base::Table"),
    (
        "Row",
        &["TableRow", "Table"],
        "gpui_kit::base::{Table, TableRow}",
    ),
    (
        "ColumnHeader",
        &["TableHead", "TableHeader", "Table"],
        "gpui_kit::base::{Table, TableHead}",
    ),
    (
        "Dialog",
        &["Dialog", "AlertDialog", "Popover"],
        "gpui_kit::base::{Dialog, Popover}",
    ),
    (
        "AlertDialog",
        &["AlertDialog", "Dialog"],
        "gpui_kit::base::{AlertDialog, Dialog}",
    ),
    (
        "TextInput",
        &["Input", "InputBase"],
        "gpui_kit::base::{Input, InputBase}",
    ),
    (
        "MultilineTextInput",
        &["Textarea", "InputBase"],
        "gpui_kit::base::{Textarea, InputBase}",
    ),
    ("Tooltip", &["Tooltip"], "gpui_kit::base::Tooltip"),
];

/// Zero-growth `[DOMAIN_EXCEPTION]` caps for `Role::*` sites inside `rv-components` where `gpui-base 1.0.0`
/// lacks required capabilities (zero `[MIGRATION_DEBT]` entries).
const KIT_BASE_BYPASS_EXCEPTION_CAPS: &[(&str, usize, &str)] = &[
    (
        "crates/rv-components/src/anchored_popover.rs",
        1,
        "[DOMAIN_EXCEPTION] AnchoredPopover builds synchronous Frame-1 popup chrome directly on `gpui_kit::base::Positioner` + `POPUP_PRIORITY` with `Role::{Dialog, Menu}`.",
    ),
    (
        "crates/rv-components/src/number_input.rs",
        2,
        "[DOMAIN_EXCEPTION] MonoNumberInput builds on `gpui_kit::base::InputBase` + `step_value` + DAW pointer scrubbing with `Role::SpinButton`.",
    ),
    (
        "crates/rv-components/src/panel.rs",
        1,
        "[DOMAIN_EXCEPTION] StepperControl exposes a read-only numeric display with `Role::SpinButton` flanked by non-focusable `MonoButton`s (`gpui_kit::base::NumberInput` requires an editable `InputState`).",
    ),
    (
        "crates/rv-components/src/segmented_tabs.rs",
        2,
        "[DOMAIN_EXCEPTION] `gpui-base 1.0.0` `Tabs`/`Tab` lacks caller-owned `FocusHandle`, `Automatic` activation mode, `TypeaheadBuffer`, and `.test_support()` on the `Tabs` root.",
    ),
    (
        "crates/rv-components/src/tabs.rs",
        4,
        "[DOMAIN_EXCEPTION] `gpui-base 1.0.0` `Tabs`/`Tab` lacks caller-owned `FocusHandle`, `Automatic` activation mode, `TypeaheadBuffer`, and `.test_support()` on the `Tabs` root.",
    ),
    (
        "crates/rv-components/src/tabs/underline.rs",
        2,
        "[DOMAIN_EXCEPTION] `gpui-base 1.0.0` `Tabs`/`Tab` lacks `Automatic` activation mode, `TypeaheadBuffer`, `SlidingIndicator`, and `.test_support()` on the `Tabs` root.",
    ),
];

/// Zero-growth caps for hitbox-clipped `.on_mouse_move(` calls inside
/// `crates/rv-components/src/`. Drags must use `WindowDragCapture` or `on_drag`/`on_drag_move`;
/// only strict within-bounds hover probes remain.
const KIT_ON_MOUSE_MOVE_EXCEPTION_CAPS: &[(&str, usize, &str)] = &[
    (
        "crates/rv-components/src/menu/popup_menu/render.rs",
        1,
        "[HOVER_PROBE] Submenu `SafePolygon` grace-corridor check tracks hover movement strictly within popup menu bounds.",
    ),
    (
        "crates/rv-components/src/plot_canvas.rs",
        1,
        "[HOVER_PROBE] PlotCanvas forwards live hover cursor coordinates strictly within canvas plot bounds.",
    ),
];

/// Zero-growth `[DOMAIN_EXCEPTION]` caps for non-constant `.border(<expr>)` layout border widths inside
/// `crates/rv-components/src/` (zero state-change jitter sites remain).
const KIT_DYNAMIC_BORDER_EXCEPTION_CAPS: &[(&str, usize, &str)] = &[(
    "crates/rv-components/src/brand_mark.rs",
    1,
    "[DOMAIN_EXCEPTION] Proportional brand emblem frame border scales monotonically with static emblem size.",
)];

struct KitSites {
    base_bypasses: Vec<(usize, &'static str, &'static str)>,
    mouse_moves: Vec<usize>,
    dynamic_borders: Vec<(usize, String)>,
}

fn path_separator(tokens: &[TokenTree]) -> bool {
    matches!(tokens, [a, b, ..] if punct(a, ':') && punct(b, ':'))
}

fn line_of(token: &TokenTree) -> usize {
    token.span().start().line
}

fn collect_base_use_tree(tokens: &[TokenTree], out: &mut BTreeSet<String>) {
    let mut i = 0;
    while i < tokens.len() {
        if let TokenTree::Group(g) = &tokens[i]
            && g.delimiter() == Delimiter::Brace
        {
            let inner: Vec<TokenTree> = g.stream().into_iter().collect();
            collect_base_use_tree(&inner, out);
            i += 1;
            continue;
        }
        if let TokenTree::Ident(id) = &tokens[i] {
            let name = id.to_string();
            // Skip module segments (`mod_name::`), `as Alias` aliases, and `self`.
            let followed_by_sep = path_separator(&tokens[i + 1..]);
            let preceded_by_as = i > 0 && ident(&tokens[i - 1], "as");
            if !followed_by_sep && !preceded_by_as && name != "self" {
                out.insert(name);
            }
        }
        i += 1;
    }
}

fn scan_base_symbols(stream: TokenStream, out: &mut BTreeSet<String>) {
    let tokens: Vec<TokenTree> = stream.into_iter().collect();
    let mut i = 0;
    while i < tokens.len() {
        // Recurse into braced/parenthesized/bracketed blocks (e.g., nested fn/mod bodies).
        if let TokenTree::Group(g) = &tokens[i] {
            scan_base_symbols(g.stream(), out);
            i += 1;
            continue;
        }
        // `use ... gpui_kit::base::...;`
        if ident(&tokens[i], "use") {
            let mut end = i + 1;
            while end < tokens.len() && !punct(&tokens[end], ';') {
                end += 1;
            }
            let stmt = &tokens[i + 1..end];
            if let Some(pos) = find_gpui_kit_base_prefix(stmt) {
                collect_base_use_tree(&stmt[pos..], out);
            }
            i = end + 1;
            continue;
        }
        // Inline qualified path `gpui_kit::base::...::Ident`
        if i + 4 < tokens.len()
            && ident(&tokens[i], "gpui_kit")
            && path_separator(&tokens[i + 1..])
            && ident(&tokens[i + 3], "base")
            && path_separator(&tokens[i + 4..])
        {
            let mut j = i + 6;
            while j < tokens.len() {
                if let TokenTree::Ident(id) = &tokens[j] {
                    if path_separator(&tokens[j + 1..]) {
                        j += 3;
                        continue;
                    }
                    out.insert(id.to_string());
                    break;
                }
                break;
            }
        }
        i += 1;
    }
}

fn find_gpui_kit_base_prefix(tokens: &[TokenTree]) -> Option<usize> {
    let mut i = 0;
    while i + 5 < tokens.len() {
        if ident(&tokens[i], "gpui_kit")
            && path_separator(&tokens[i + 1..])
            && ident(&tokens[i + 3], "base")
            && path_separator(&tokens[i + 4..])
        {
            return Some(i + 6);
        }
        i += 1;
    }
    None
}

fn is_screaming_snake_ident(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && s.bytes().any(|b| b.is_ascii_uppercase())
}

fn is_const_path(tokens: &[TokenTree]) -> bool {
    let mut i = 0;
    let mut last_ident: Option<String> = None;
    while i < tokens.len() {
        let TokenTree::Ident(id) = &tokens[i] else {
            return false;
        };
        last_ident = Some(id.to_string());
        i += 1;
        if i == tokens.len() {
            break;
        }
        if !path_separator(&tokens[i..]) {
            return false;
        }
        i += 2;
        if i >= tokens.len() {
            return false;
        }
    }
    last_ident.is_some_and(|s| is_screaming_snake_ident(&s))
}

fn is_literal_px_call(tokens: &[TokenTree]) -> bool {
    let mut i = 0;
    while i + 3 < tokens.len() && matches!(&tokens[i], TokenTree::Ident(_)) {
        if path_separator(&tokens[i + 1..]) {
            i += 3;
        } else {
            break;
        }
    }
    let Some(fn_tok) = tokens.get(i) else {
        return false;
    };
    let Some(TokenTree::Group(arg_group)) = tokens.get(i + 1) else {
        return false;
    };
    if i + 2 != tokens.len()
        || !ident(fn_tok, "px")
        || arg_group.delimiter() != Delimiter::Parenthesis
    {
        return false;
    }
    let inner: Vec<TokenTree> = arg_group.stream().into_iter().collect();
    matches!(inner.as_slice(), [TokenTree::Literal(_)])
}

fn is_safe_constant_border_arg(arg_group: &TokenTree) -> Option<bool> {
    let TokenTree::Group(g) = arg_group else {
        return None;
    };
    let tokens: Vec<TokenTree> = g.stream().into_iter().collect();
    // Multi-arg `.border(theme, t)` belongs to helper methods (e.g. SurfaceVariant::border), not GPUI Styled::border.
    if tokens.iter().any(|t| punct(t, ',')) {
        return None;
    }
    Some(is_const_path(&tokens) || is_literal_px_call(&tokens))
}

fn scan_kit_stream(stream: TokenStream, base_symbols: &BTreeSet<String>, out: &mut KitSites) {
    let tokens: Vec<TokenTree> = stream.into_iter().collect();
    let mut i = 0;
    while i < tokens.len() {
        if let TokenTree::Group(g) = &tokens[i] {
            scan_kit_stream(g.stream(), base_symbols, out);
            i += 1;
            continue;
        }
        // Role::<Variant> check
        if ident(&tokens[i], "Role")
            && path_separator(&tokens[i + 1..])
            && let Some(TokenTree::Ident(variant)) = tokens.get(i + 3)
        {
            let variant_name = variant.to_string();
            if let Some(&(_, required_any, guidance)) = BASE_PRIMITIVE_ROLES
                .iter()
                .find(|(role, _, _)| *role == variant_name)
                && !required_any.iter().any(|sym| base_symbols.contains(*sym))
            {
                let role_label = BASE_PRIMITIVE_ROLES
                    .iter()
                    .find(|(role, _, _)| *role == variant_name)
                    .map_or("", |(role, _, _)| *role);
                out.base_bypasses
                    .push((line_of(&tokens[i]), role_label, guidance));
            }
        }
        // `.on_mouse_move(` and `.border(` checks
        if punct(&tokens[i], '.')
            && let Some(method_tok) = tokens.get(i + 1)
            && let Some(arg_tok @ TokenTree::Group(arg_group)) = tokens.get(i + 2)
            && arg_group.delimiter() == Delimiter::Parenthesis
        {
            if ident(method_tok, "on_mouse_move") {
                out.mouse_moves.push(line_of(method_tok));
            } else if ident(method_tok, "border")
                && let Some(is_const) = is_safe_constant_border_arg(arg_tok)
                && !is_const
            {
                out.dynamic_borders
                    .push((line_of(method_tok), arg_group.stream().to_string()));
            }
        }
        i += 1;
    }
}

fn scan_kit_file(source: &Source) -> KitSites {
    let prod = source.production_tokens();
    let mut base_symbols = BTreeSet::new();
    scan_base_symbols(prod.clone(), &mut base_symbols);
    let mut sites = KitSites {
        base_bypasses: Vec::new(),
        mouse_moves: Vec::new(),
        dynamic_borders: Vec::new(),
    };
    scan_kit_stream(prod, &base_symbols, &mut sites);
    sites
}

type CapEntry = (&'static str, usize, &'static str);

struct CapPolicy<'a> {
    caps: &'a [CapEntry],
    table_name: &'a str,
    kind: &'a str,
    guidance: &'a str,
}

fn check_table_caps(
    root: &Path,
    path: &Path,
    lines: &[usize],
    policy: CapPolicy<'_>,
    report: &mut Report,
) -> Option<usize> {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let actual = lines.len();
    let cap_entry = policy
        .caps
        .iter()
        .find(|(name, _, _)| rel == Path::new(name));
    if actual == 0 {
        if let Some(&(_, cap, _)) = cap_entry {
            report.warnings.push(format!(
                "{}: {} count dropped to 0 (cap={cap}); remove from {}",
                rel.display(),
                policy.kind,
                policy.table_name,
            ));
        }
        return None;
    }
    match cap_entry {
        Some(&(_, cap, rationale)) if actual > cap => {
            report.error(
                root,
                path,
                lines[actual - 1],
                format!(
                    "{} count {actual} exceeds strict cap {cap} ({rationale})",
                    policy.kind
                ),
            );
            None
        }
        Some(&(_, cap, _)) if actual < cap => {
            report.warnings.push(format!(
                "{}: {} count dropped to {actual} (cap={cap}); lower cap in {}",
                rel.display(),
                policy.kind,
                policy.table_name,
            ));
            Some(actual)
        }
        Some(_) => Some(actual),
        None => {
            report.error(
                root,
                path,
                lines[0],
                format!(
                    "unallowlisted {} (count={actual}); {}",
                    policy.kind, policy.guidance
                ),
            );
            None
        }
    }
}

pub(crate) fn check(sources: &Sources, report: &mut Report) {
    let root = &sources.root;
    let Ok(files) = sources.production(KIT_COMPONENTS_DIR) else {
        return;
    };
    let mut tracked_totals = [0usize; 3];
    let mut tracked_files = [0usize; 3];

    for (path, source) in files {
        let rel = path.strip_prefix(root).unwrap_or(path);
        let sites = scan_kit_file(source);

        if !sites.base_bypasses.is_empty()
            || KIT_BASE_BYPASS_EXCEPTION_CAPS
                .iter()
                .any(|(n, _, _)| rel == Path::new(n))
        {
            let bypass_lines: Vec<usize> = sites
                .base_bypasses
                .iter()
                .map(|(line, _, _)| *line)
                .collect();
            let detail = sites
                .base_bypasses
                .first()
                .map(|(_, role, guidance)| {
                    format!(
                        "raw `Role::{role}` bypasses `gpui-base`; wrap `{guidance}` (or add a justified [DOMAIN_EXCEPTION] cap)"
                    )
                })
                .unwrap_or_default();
            if let Some(n) = check_table_caps(
                root,
                path,
                &bypass_lines,
                CapPolicy {
                    caps: KIT_BASE_BYPASS_EXCEPTION_CAPS,
                    table_name: "KIT_BASE_BYPASS_EXCEPTION_CAPS",
                    kind: "`gpui-base` role bypass",
                    guidance: &detail,
                },
                report,
            ) {
                tracked_files[0] += 1;
                tracked_totals[0] += n;
            }
        }

        if let Some(n) = check_table_caps(
            root,
            path,
            &sites.mouse_moves,
            CapPolicy {
                caps: KIT_ON_MOUSE_MOVE_EXCEPTION_CAPS,
                table_name: "KIT_ON_MOUSE_MOVE_EXCEPTION_CAPS",
                kind: "hitbox-clipped `.on_mouse_move(`",
                guidance: "use `rv_ui_kit::cdk::drag_drop::WindowDragCapture` (or `gpui-base` `on_drag`/`on_drag_move`) for drags so pointer capture never drops outside bounds, or document a [HOVER_PROBE] cap",
            },
            report,
        ) {
            tracked_files[1] += 1;
            tracked_totals[1] += n;
        }

        let border_lines: Vec<usize> = sites
            .dynamic_borders
            .iter()
            .map(|(line, _)| *line)
            .collect();
        let border_arg = sites
            .dynamic_borders
            .first()
            .map(|(_, expr)| expr.as_str())
            .unwrap_or("<expr>");
        let border_guidance = format!(
            "dynamic `.border({border_arg})` layout border width can cause state-change jitter; use constant `.border_1()` or a `SCREAMING_SNAKE` / `px(literal)` const + zero-blur `rv_ui_kit::elevation` shadows"
        );
        if let Some(n) = check_table_caps(
            root,
            path,
            &border_lines,
            CapPolicy {
                caps: KIT_DYNAMIC_BORDER_EXCEPTION_CAPS,
                table_name: "KIT_DYNAMIC_BORDER_EXCEPTION_CAPS",
                kind: "non-constant `.border(<expr>)`",
                guidance: &border_guidance,
            },
            report,
        ) {
            tracked_files[2] += 1;
            tracked_totals[2] += n;
        }
    }

    if tracked_files != [0, 0, 0] {
        report.warnings.push(format!(
            "kit_primitives: tracking {} `gpui-base` bypass site(s) in {} file(s), {} `.on_mouse_move(` site(s) in {} file(s), {} non-constant `.border(...)` site(s) in {} file(s) under zero-growth caps",
            tracked_totals[0],
            tracked_files[0],
            tracked_totals[1],
            tracked_files[1],
            tracked_totals[2],
            tracked_files[2],
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::tests::Fixture;

    fn report_for(files: &[(&str, &str)]) -> Report {
        let (_fixture, sources) = Fixture::ui_sources(files);
        let mut report = Report::default();
        check(&sources, &mut report);
        report
    }

    #[test]
    fn allows_gpui_base_roles_window_drag_capture_const_borders_and_tests() {
        let report = report_for(&[(
            "crates/rv-components/src/good_slider.rs",
            "
            use gpui_kit::base::{Dialog as BaseDialog, Slider, Switch};
            const THUMB_BORDER_PX: Pixels = px(1.5);
            pub fn render_good() {
                let s = Slider::new().child(WindowDragCapture::new(|_,_,_|{}, |_,_,_|{}));
                let sw = Switch::new(\"x\").role(Role::Switch);
                let dlg = BaseDialog::new().role(Role::Dialog);
                let box1 = div().border(THUMB_BORDER_PX).border(px(1.));
                let multi = variant.border(&theme, t);
            }
            #[cfg(test)]
            mod tests {
                fn probe() {
                    div().role(Role::Slider).on_mouse_move(|_,_,_|{}).border(if true { px(1.) } else { px(2.) });
                }
            }
            ",
        )]);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
    }

    #[test]
    fn rejects_unallowlisted_gpui_base_bypass_clipped_drag_and_dynamic_border() {
        let report = report_for(&[(
            "crates/rv-components/src/bad_slider.rs",
            "
            pub fn render_bad(selected: bool) {
                let w = if selected { px(1.5) } else { px(1.0) };
                div()
                    .role(Role::Slider)
                    .on_mouse_move(|_,_,_|{})
                    .border(w);
            }
            ",
        )]);
        assert_eq!(report.errors.len(), 3, "errors: {:?}", report.errors);
        assert!(report.errors.iter().any(|e| e.contains("Role::Slider")));
        assert!(report.errors.iter().any(|e| e.contains(".on_mouse_move(")));
        assert!(report.errors.iter().any(|e| e.contains(".border(w)")));
    }

    #[test]
    fn rejects_tab_bypass_without_tabs_and_respects_alias_imports() {
        let bypassed = report_for(&[(
            "crates/rv-components/src/bad_tabs.rs",
            "use gpui_kit::base::Button;\npub fn render() { div().role(Role::Tab); }\n",
        )]);
        assert_eq!(bypassed.errors.len(), 1);
        assert!(bypassed.errors[0].contains("Role::Tab"));

        let ok = report_for(&[(
            "crates/rv-components/src/ok_tabs.rs",
            "use gpui_kit::base::{Tabs as BaseTabs, Tab as BaseTab};\npub fn render() { BaseTabs::new().child(BaseTab::new().role(Role::Tab)); }\n",
        )]);
        assert!(ok.errors.is_empty(), "errors: {:?}", ok.errors);
    }

    #[test]
    fn enforces_zero_growth_caps_and_ratchet_warnings() {
        let exceeded = report_for(&[(
            "crates/rv-components/src/panel.rs",
            "pub fn f() { div().role(Role::SpinButton).role(Role::SpinButton); }\n",
        )]);
        assert!(
            exceeded
                .errors
                .iter()
                .any(|e| e.contains("exceeds strict cap 1")),
            "expected cap error, got {:?}",
            exceeded.errors
        );

        let dropped = report_for(&[(
            "crates/rv-components/src/panel.rs",
            "use gpui_kit::base::NumberInput;\npub fn f() { NumberInput::new().role(Role::SpinButton); }\n",
        )]);
        assert!(dropped.errors.is_empty());
        assert!(
            dropped
                .warnings
                .iter()
                .any(|w| w.contains("count dropped to 0")
                    && w.contains("KIT_BASE_BYPASS_EXCEPTION_CAPS")),
            "expected ratchet warning, got {:?}",
            dropped.warnings
        );
    }
}
