use proc_macro2::{Delimiter, TokenStream, TokenTree};

use super::ui_roots::ui_source_roots;
use crate::Report;
use crate::token::{Source, Sources, cfg_test, is_test_only_file, punct};

// The ceiling applies to every production UI module.
const DEFAULT_MAX_LINES: usize = 1200;

fn scan_builder_focus_order(stream: TokenStream) -> Vec<(usize, usize)> {
    let mut violations = Vec::new();
    scan_chain(stream, false, &mut violations);
    violations
}

fn scan_chain(
    stream: TokenStream,
    propagate: bool,
    violations: &mut Vec<(usize, usize)>,
) -> Option<usize> {
    let tokens: Vec<_> = stream.into_iter().collect();
    let mut focus_line = None;
    let mut receiver = String::new();
    let mut i = 0;
    while i < tokens.len() {
        if punct(&tokens[i], '.')
            && let [TokenTree::Ident(method), TokenTree::Group(args), ..] = &tokens[i + 1..]
            && args.delimiter() == Delimiter::Parenthesis
        {
            let method = method.to_string();
            let line = tokens[i].span().start().line;
            let focus_track = matches!(method.as_str(), "track_focus" | "track_with_scroll")
                || (method == "track"
                    && (receiver.contains("focus") || receiver.contains("scope")));
            if focus_track {
                focus_line.get_or_insert(line);
            } else if method == "test_support"
                && let Some(focus) = focus_line.take()
            {
                violations.push((focus, line));
            }
            let conditional = matches!(method.as_str(), "when" | "when_some");
            let inner_focus = scan_chain(args.stream(), conditional, violations);
            if conditional && focus_line.is_none() {
                focus_line = inner_focus;
            }
            receiver.push('.');
            receiver.push_str(&method.to_lowercase());
            i += 3;
            continue;
        }
        let token = &tokens[i];
        if punct(token, ';') || punct(token, ',') {
            if !propagate {
                focus_line = None;
            }
            receiver.clear();
        } else if punct(token, '=')
            && !(i > 0
                && ['=', '!', '<', '>']
                    .iter()
                    .any(|ch| punct(&tokens[i - 1], *ch)))
            && !tokens
                .get(i + 1)
                .is_some_and(|next| punct(next, '=') || punct(next, '>'))
        {
            focus_line = None;
            receiver.clear();
        } else {
            match token {
                TokenTree::Group(group) => {
                    scan_chain(group.stream(), false, violations);
                }
                TokenTree::Ident(name) => receiver.push_str(&name.to_string().to_lowercase()),
                TokenTree::Punct(p) => receiver.push(p.as_char()),
                TokenTree::Literal(_) => {}
            }
        }
        i += 1;
    }
    focus_line
}

fn count_non_test_lines(source: &Source) -> usize {
    let lines: Vec<_> = source.text.split_inclusive('\n').collect();
    let mut marks = vec![LineMarks::default(); lines.len()];
    mark_lines(source.tokens.clone(), &lines, &mut marks);
    let mut count = 0;
    let mut i = 0;
    while i < lines.len() {
        if !marks[i].cfg_test {
            // Python splitlines also counts Unicode separators inside Rust literals.
            count += lines[i]
                .split_inclusive([
                    '\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}',
                    '\u{2028}', '\u{2029}',
                ])
                .count()
                - lines[i].matches("\r\n").count();
            i += 1;
            continue;
        }
        i += 1;
        while i < lines.len() {
            let line = lines[i].trim();
            if !line.starts_with("#[") && !line.starts_with("//") && !line.is_empty() {
                break;
            }
            i += 1;
        }
        if i < lines.len() && lines[i].trim().ends_with(';') {
            i += 1;
            continue;
        }
        // Preserve Python's line-based boundaries, including fields and multi-line statements.
        let mut depth = 0;
        let mut opened = false;
        while i < lines.len() {
            depth += marks[i].brace_delta;
            opened |= marks[i].opens_brace;
            i += 1;
            if opened && depth <= 0 {
                break;
            }
        }
    }
    count
}

#[derive(Clone, Copy, Default)]
struct LineMarks {
    cfg_test: bool,
    opens_brace: bool,
    brace_delta: i32,
}

fn mark_lines(stream: TokenStream, lines: &[&str], marks: &mut [LineMarks]) {
    let tokens: Vec<_> = stream.into_iter().collect();
    for (i, token) in tokens.iter().enumerate() {
        if punct(token, '#')
            && let Some(attribute) = tokens.get(i + 1)
            && cfg_test(attribute)
        {
            let start = token.span().start();
            if attribute.span().end().line == start.line
                && lines[start.line - 1].trim_start().starts_with("#[")
                && lines[start.line - 1]
                    .chars()
                    .take(start.column)
                    .all(char::is_whitespace)
            {
                marks[start.line - 1].cfg_test = true;
            }
        }
        if let TokenTree::Group(group) = token {
            if group.delimiter() == Delimiter::Brace {
                let start = &mut marks[group.span_open().start().line - 1];
                start.opens_brace = true;
                start.brace_delta += 1;
                marks[group.span_close().end().line - 1].brace_delta -= 1;
            }
            mark_lines(group.stream(), lines, marks);
        }
    }
}

pub(crate) fn check(sources: &Sources, report: &mut Report) {
    let root = &sources.root;
    let ui_dirs: Vec<_> = ui_source_roots(sources)
        .iter()
        .map(|dir| root.join(dir))
        .collect();
    if let Some(missing) = ui_dirs.iter().find(|path| !path.is_dir()) {
        report.error(root, missing, 1, "missing directory");
        return;
    }
    let files = match sources.all() {
        Ok(files) => files,
        Err(err) => {
            report.errors.push(err.to_owned());
            return;
        }
    };
    for (path, source) in files {
        // Focus order also applies to tests and examples outside each crate's src directory.
        let Some(ui_src) = ui_dirs.iter().find(|dir| {
            dir.parent()
                .is_some_and(|crate_dir| path.starts_with(crate_dir))
        }) else {
            continue;
        };
        for (focus_line, test_support_line) in scan_builder_focus_order(source.tokens.clone()) {
            report.error(root, path, focus_line, format!(
                "focus registration precedes `.test_support()` (at line {test_support_line}) on the same builder chain; register `.test_support()` before `.track_focus(&handle)` / `.track(...)` / `.track_with_scroll(...)`"
            ));
        }
        let rel = path.strip_prefix(root).unwrap_or(path);
        if !path.starts_with(ui_src) || is_test_only_file(rel) {
            continue;
        }
        let non_test = count_non_test_lines(source);
        if non_test > DEFAULT_MAX_LINES {
            report.error(root, path, 1, format!(
                "{non_test} non-test lines exceeds ceiling of {DEFAULT_MAX_LINES} (split module instead of growing it)"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::rules::tests::Fixture;

    fn focus_order(text: &str) -> Vec<(usize, usize)> {
        scan_builder_focus_order(Source::parse(text).expect("valid Rust tokens").tokens)
    }

    #[test]
    fn original_focus_order_cases() {
        let bad_chain = "\
    fn view() {
        div()
            .id(\"my-btn\")
            .track_focus(&handle)
            .test_support()
    }
    ";
        assert_eq!(focus_order(bad_chain), [(4, 5)]);

        let cond_chain = "\
    fn view() {
        div()
            .id(\"my-row\")
            .when(active, |el| el.track_focus(&handle))
            .test_support()
    }
    ";
        assert_eq!(focus_order(cond_chain), [(4, 5)]);

        let bad_scope_track = "\
    fn view() {
        self.ai_overlay_focus
            .track(div().id(\"x\"))
            .test_support()
    }
    ";
        assert_eq!(focus_order(bad_scope_track), [(3, 4)]);

        let bad_menu_scroll_track = "\
    fn view() {
        self.menu_focus
            .track_with_scroll(menu, None)
            .test_support()
    }
    ";
        assert_eq!(focus_order(bad_menu_scroll_track), [(3, 4)]);

        let good_scope_track_inner = "\
    fn view() {
        self.ai_overlay_focus
            .track(div().id(\"x\").test_support())
            .absolute()
    }
    ";
        assert!(focus_order(good_scope_track_inner).is_empty());

        let good_chain_with_child_focus = "\
    fn view() {
        div()
            .id(\"outer\")
            .test_support()
            .track_focus(&outer_focus)
            .child(Button::new(\"inner\").track_focus(&inner_focus))
    }
    ";
        assert!(focus_order(good_chain_with_child_focus).is_empty());
    }

    #[test]
    fn conditional_focus_and_scope_receivers_propagate_only_to_their_chain() {
        for chain in [
            "div().when_some(value, |el, value| el.track_focus(&value)).test_support()",
            "div().when(active, |el| el.when_some(value, |el, v| el.track_focus(v))).test_support()",
            "FOCUS.read(cx).track(div()).test_support()",
            "self.scope.track(div()).test_support()",
            "div().when(active, |el| el.track_focus(a), other).test_support()",
        ] {
            assert_eq!(focus_order(chain), [(1, 1)], "{chain}");
        }
        for chain in [
            "div().child(child.track_focus(&focus)).test_support()",
            "div().child(focus.read(cx)).track(child).test_support()",
            "div().id(\"focus\").track(child).test_support()",
            "div().when(active, |el| el.test_support().track_focus(&focus))",
            "div().track_focus(&focus); other.test_support()",
            "(div().track_focus(&focus), other.test_support())",
            "div().track_focus(&focus) = other.test_support()",
            "// div().track_focus(&focus).test_support()\nconst TEXT: &str = r#\".track_focus(f).test_support()\"#;",
        ] {
            assert!(focus_order(chain).is_empty(), "{chain}");
        }
    }

    #[test]
    fn focus_is_consumed_and_span_lines_survive_comments_and_literals() {
        let source = "div()\n\
                      .track_focus(&first) /* nested /* .test_support() */ */\n\
                      .track_focus(&second)\n\
                      .test_support().test_support()\n\
                      .track_with_scroll(menu, None)\n\
                      .test_support()";
        assert_eq!(focus_order(source), [(2, 4), (5, 6)]);
    }

    #[test]
    fn legacy_non_test_line_boundaries() {
        let cases = [
            ("", 0),
            ("fn production() {}", 1),
            ("fn production() {}\r\n\r\n", 2),
            ("const TEXT: &str = \"a\u{2028}\u{2029}b\";\n", 3),
            ("// end\u{2028}", 1),
            ("// end\u{2028}\n", 2),
            (
                "fn before() {}\n#[allow(dead_code)]\n#[cfg(test)]\n// fixture\n\n#[path = \"test.rs\"]\nmod tests;\nfn after() {}\n",
                3,
            ),
            (
                "fn before() {}\n#[cfg(test)]\nmod tests {\n#[cfg(test)]\nfn nested() {}\n}\nfn after() {}\n",
                2,
            ),
            (
                "struct State {\n#[cfg(test)]\ntest: bool,\nlive: bool,\n}\nimpl State {\nfn live() {}\n}\nfn after() {}\n",
                4,
            ),
            (
                "fn before() {}\n#[cfg(test)]\ntype Gate = (\nA,\nB,\n);\nfn next() {\nlive();\n}\nfn after() {}\n",
                2,
            ),
            (
                "#[cfg(test)] fn fixture() {}\nfn production() {}\nfn after() {}\n",
                1,
            ),
            ("#[cfg(\ntest\n)]\nfn production() {}\n", 4),
            ("#[cfg(not(test))]\nfn production() {}\n", 2),
            ("#[allow(dead_code)] #[cfg(test)]\nfn fixture() {}\n", 2),
        ];
        for (text, expected) in cases {
            assert_eq!(
                count_non_test_lines(&Source::parse(text).expect("valid Rust tokens")),
                expected,
                "{text:?}"
            );
        }
    }

    fn report_for(relative: &str, text: &str) -> Report {
        let (_fixture, sources) = Fixture::ui_sources(&[(relative, text)]);
        let mut report = Report::default();
        check(&sources, &mut report);
        report
    }

    #[test]
    fn ceiling_applies_to_kit_and_plugin_sources() {
        let oversized = "fn line() {}\n".repeat(1201);
        for path in [
            "crates/rv-components/src/huge.rs",
            "crates/plugins/demo/src/lib.rs",
        ] {
            let report = report_for(path, &oversized);
            assert_eq!(report.errors.len(), 1, "{path}: {:?}", report.errors);
            assert!(report.errors[0].starts_with(&format!(
                "{path}:1: 1201 non-test lines exceeds ceiling of 1200"
            )));
        }
    }

    #[test]
    fn god_file_case_and_exact_ceiling_boundaries() {
        let path = "crates/rv-ui/src/new_giant_pane.rs";
        let oversized = format!(
            "{}#[cfg(test)]\nmod tests {{\n{}}}\n",
            "pub fn line() {}\n".repeat(DEFAULT_MAX_LINES + 5),
            "// test\n".repeat(500)
        );
        let report = report_for(path, &oversized);
        assert!(report.errors.iter().any(|error| {
            error.contains("new_giant_pane.rs:1: 1205 non-test lines exceeds ceiling of 1200")
        }));
        assert!(report.warnings.is_empty());
        assert!(
            report_for(path, &"\n".repeat(DEFAULT_MAX_LINES))
                .errors
                .is_empty()
        );
        assert_eq!(
            report_for(path, &"\n".repeat(DEFAULT_MAX_LINES + 1))
                .errors
                .len(),
            1
        );

        // The former god files get no legacy allowance: the default ceiling applies to them too.
        for path in [
            "crates/rv-ui/src/state.rs",
            "crates/rv-ui/src/library/mod.rs",
            "crates/plugins/chat/src/lib.rs",
            "crates/plugins/properties/src/batch/mod.rs",
            "crates/plugins/properties/src/single/mod.rs",
            "crates/plugins/chat/src/message_parts.rs",
        ] {
            let report = report_for(path, &"\n".repeat(DEFAULT_MAX_LINES));
            assert!(
                report.errors.is_empty() && report.warnings.is_empty(),
                "{path}"
            );
            let report = report_for(path, &"\n".repeat(DEFAULT_MAX_LINES + 1));
            assert_eq!(report.errors.len(), 1, "{path}");
            assert!(
                report.errors[0].contains("exceeds ceiling of 1200"),
                "{path}"
            );
            assert!(report.warnings.is_empty(), "{path}");
        }
    }

    #[test]
    fn test_files_skip_size_checks_but_still_check_focus_order() {
        for relative in [
            "src/tests.rs",
            "src/parity_tests.rs",
            "src/library/test_support.rs",
            "src/ui_tree_audit.rs",
            "src/scroller_tests.rs",
            "src/tests/fixture.rs",
            "src/test_support/fixture.rs",
            "tests/rendering.rs",
            "examples/playground.rs",
        ] {
            let path = format!("crates/rv-ui/{relative}");
            let text = format!(
                "div().track_focus(&focus).test_support();\n{}",
                "\n".repeat(1201)
            );
            let report = report_for(&path, &text);
            assert_eq!(report.errors.len(), 1, "{relative}");
            assert!(report.errors[0].contains(&format!("{path}:1: focus registration")));
        }
        assert!(!is_test_only_file(Path::new(
            "crates/rv-ui/src/test_support_view.rs"
        )));
    }
}
