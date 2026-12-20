use std::collections::BTreeSet;

use proc_macro2::{Delimiter, TokenStream, TokenTree};

use super::ui_roots::{production_files, ui_source_roots};
use crate::Report;
use crate::token::{Sources, ident, punct};

fn command_imports(tokens: &[TokenTree], prefix: &[String], paths: &mut BTreeSet<Vec<String>>) {
    for branch in tokens.split(|token| punct(token, ',')) {
        let mut path = prefix.to_vec();
        let mut alias = None;
        let mut tokens = branch.iter();
        while let Some(token) = tokens.next() {
            match token {
                TokenTree::Ident(name) if name == "as" => {
                    alias = tokens.next().and_then(|token| match token {
                        TokenTree::Ident(name) => Some(name.to_string()),
                        _ => None,
                    });
                }
                TokenTree::Ident(name) => path.push(name.to_string()),
                TokenTree::Punct(p) if p.as_char() == '*' => path.push("*".into()),
                TokenTree::Group(group) if group.delimiter() == Delimiter::Brace => {
                    let nested: Vec<_> = group.stream().into_iter().collect();
                    command_imports(&nested, &path, paths);
                    path.clear();
                }
                _ => {}
            }
        }
        if path.last().is_some_and(|name| name == "self") {
            path.pop();
        }
        let Some(name) = alias.or_else(|| path.last().cloned()) else {
            continue;
        };
        let segments: Vec<_> = path.iter().map(String::as_str).collect();
        match segments.as_slice() {
            ["std", "process"] => {
                paths.insert(vec![name, "Command".into()]);
            }
            ["std", "process", "Command"] => {
                paths.insert(vec![name]);
            }
            ["std", "process", "*"] => {
                paths.insert(vec!["Command".into()]);
            }
            _ => {}
        }
    }
}

fn collect_imports(stream: TokenStream, paths: &mut BTreeSet<Vec<String>>) {
    let tokens: Vec<_> = stream.into_iter().collect();
    let mut i = 0;
    while i < tokens.len() {
        if ident(&tokens[i], "use") {
            let end = tokens[i..]
                .iter()
                .position(|token| punct(token, ';'))
                .map_or(tokens.len(), |end| i + end);
            command_imports(&tokens[i + 1..end], &[], paths);
            i = end;
        } else if let TokenTree::Group(group) = &tokens[i] {
            collect_imports(group.stream(), paths);
        }
        i += 1;
    }
}

fn constructions(stream: TokenStream, paths: &BTreeSet<Vec<String>>, lines: &mut Vec<usize>) {
    let tokens: Vec<_> = stream.into_iter().collect();
    for (i, token) in tokens.iter().enumerate() {
        if let TokenTree::Group(group) = token {
            constructions(group.stream(), paths, lines);
        }
        // An imported `Command` must not match the tail of GPUI's qualified path.
        if i >= 3
            && punct(&tokens[i - 1], ':')
            && punct(&tokens[i - 2], ':')
            && matches!(&tokens[i - 3], TokenTree::Ident(name)
                if !["return", "break", "yield", "if", "while", "match", "in"]
                    .iter().any(|keyword| name == keyword))
            && !(i >= 4 && punct(&tokens[i - 4], '\''))
        {
            continue;
        }
        if paths.iter().any(|path| {
            let end = i + path.len() * 3;
            end + 1 < tokens.len()
                && path.iter().enumerate().all(|(part, name)| {
                    let offset = i + part * 3;
                    ident(&tokens[offset], name)
                        && punct(&tokens[offset + 1], ':')
                        && punct(&tokens[offset + 2], ':')
                })
                && ident(&tokens[end], "new")
                && matches!(&tokens[end + 1], TokenTree::Group(g) if g.delimiter() == Delimiter::Parenthesis)
        }) {
            lines.push(token.span().start().line);
        }
    }
}

/// `AppService` engine handles. They are `pub` only with `rv-app/test-support`, which a
/// workspace test or `--all-targets` build unifies into the UI's own build, so the compiler
/// alone cannot keep production UI off them (`docs/project-decisions.md` #30).
const ENGINE_HANDLES: &[&str] = &[
    "agent",
    "audio_player",
    "cover_cache",
    "db",
    "logger",
    "mcp",
    "persistence",
    "playback_cache",
    "providers",
    "quit_guard",
    "repo",
    "secrets",
    "settings_service",
    "skills",
];

/// `.handle()` calls (no arguments) of an [`ENGINE_HANDLES`] name.
fn engine_handle_calls(stream: TokenStream, calls: &mut Vec<(usize, String)>) {
    let tokens: Vec<_> = stream.into_iter().collect();
    for (i, token) in tokens.iter().enumerate() {
        if let TokenTree::Group(group) = token {
            engine_handle_calls(group.stream(), calls);
        }
        if i >= 1
            && punct(&tokens[i - 1], '.')
            && let TokenTree::Ident(name) = token
            && ENGINE_HANDLES.iter().any(|handle| name == handle)
            && matches!(tokens.get(i + 1), Some(TokenTree::Group(args))
                if args.delimiter() == Delimiter::Parenthesis && args.stream().is_empty())
        {
            calls.push((token.span().start().line, name.to_string()));
        }
    }
}

pub(crate) fn check(sources: &Sources, report: &mut Report) {
    let root = &sources.root;
    let ui_roots = ui_source_roots(sources);
    let Some(files) = production_files(
        sources,
        &ui_roots,
        "missing production UI source directory",
        report,
    ) else {
        return;
    };
    for (path, source) in files {
        let tokens = source.production_tokens();
        let mut paths = BTreeSet::from([vec!["std".into(), "process".into(), "Command".into()]]);
        collect_imports(tokens.clone(), &mut paths);
        let mut lines = Vec::new();
        constructions(tokens, &paths, &mut lines);
        for line in lines {
            report.error(root, path, line,
                "`std::process::Command` construction is forbidden in production UI; delegate process work through rv-app to the appropriate engine");
        }
        let mut calls = Vec::new();
        engine_handle_calls(source.production_tokens(), &mut calls);
        for (line, name) in calls {
            report.error(root, path, line, format!(
                "`.{name}()` reaches an `AppService` engine handle from production UI; use AppService's narrow methods (docs/project-decisions.md #30)"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::tests::Fixture;

    fn report_for(relative: &str, text: &str) -> Report {
        let (_fixture, sources) = Fixture::ui_sources(&[(relative, text)]);
        let mut report = Report::default();
        check(&sources, &mut report);
        report
    }

    #[test]
    fn plugin_source_cannot_spawn_processes() {
        let report = report_for(
            "crates/plugins/demo/src/lib.rs",
            "fn spawn() { std::process::Command::new(\"ffmpeg\"); }",
        );
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert!(report.errors[0].starts_with(
            "crates/plugins/demo/src/lib.rs:1: `std::process::Command` construction is forbidden"
        ));
    }

    #[test]
    fn original_ten_import_cases() {
        for (imports, constructor) in [
            ("", "std::process::Command"),
            ("", "::std :: process :: Command"),
            ("use std::process::Command;", "Command"),
            ("use std::process::Command as Child;", "Child"),
            ("use std::process::{Command as Child, Stdio};", "Child"),
            (
                "use std::{env, process::{Command as Child, Stdio}};",
                "Child",
            ),
            ("use std::process;", "process::Command"),
            ("use std::process as child;", "child::Command"),
            ("use std::process::{self, Stdio};", "process::Command"),
            ("use std::process::*;", "Command"),
        ] {
            let report = report_for(
                "crates/rv-ui/src/pane.rs",
                &format!("{imports}\nfn bad() {{ {constructor}::new(\"ffprobe\"); }}\n"),
            );
            assert_eq!(report.errors.len(), 1, "{imports}: {:?}", report.errors);
            assert!(
                report.errors[0].contains("pane.rs:2:"),
                "{:?}",
                report.errors
            );
        }
    }

    #[test]
    fn original_scope_and_exclusion_cases() {
        let spawn = "fn fixture() { std::process::Command::new(\"ffmpeg\"); }\n";
        for name in [
            "tests.rs",
            "player_tests.rs",
            "tests/fixture.rs",
            "test_support.rs",
        ] {
            assert!(
                report_for(&format!("crates/rv-ui/src/{name}"), spawn)
                    .errors
                    .is_empty()
            );
        }
        for engine in ["rv-audio", "rv-media", "rv-ai", "rv-taglib"] {
            assert!(
                report_for(&format!("crates/{engine}/src/lib.rs"), spawn)
                    .errors
                    .is_empty()
            );
        }
        let clean = format!(
            "use gpui_kit::component::command::Command;\n\
             fn view() {{ Command::new(\"palette\"); std::thread::sleep(delay); }}\n\
             // std::process::Command::new(\"comment\");\n\
             const NOTE: &str = r#\"std::process::Command::new(\"literal\")\"#;\n\
             #[cfg(test)]\nmod tests {{\n{spawn}}}\n\
             #[cfg(test)]\n{spawn}"
        );
        assert!(
            report_for("crates/rv-ui/src/pane.rs", &clean)
                .errors
                .is_empty()
        );
        let mixed = format!("#[cfg(test)]\nmod tests {{\n{spawn}}}\n{spawn}");
        let report = report_for("crates/rv-ui/src/pane.rs", &mixed);
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert!(report.errors[0].contains("pane.rs:5:"));
        let report = report_for("crates/rv-components/src/bad.rs", spawn);
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert!(report.errors[0].contains("rv-components/src/bad.rs:1:"));
    }

    #[test]
    fn test_imports_do_not_leak_and_qualified_gpui_paths_stay_allowed() {
        for source in [
            "#[cfg(test)] use std::process::Command; fn view() { Command::new(\"palette\"); }",
            "#[cfg(test)] mod tests { use std::process::Command; } fn view() { Command::new(\"palette\"); }",
            "use std::process::Command; fn view() { gpui_kit::component::command::Command::new(\"palette\"); }",
        ] {
            assert!(
                report_for("crates/rv-ui/src/pane.rs", source)
                    .errors
                    .is_empty(),
                "{source}"
            );
        }
        let report = report_for(
            "crates/rv-ui/src/pane.rs",
            "#[cfg(test)] fn fixture() {} fn live() { Some(::std::process::Command::new(\"ffmpeg\")); }",
        );
        assert_eq!(report.errors.len(), 1);
        assert!(report.errors[0].contains("pane.rs:1:"));
    }

    #[test]
    fn engine_handle_calls_are_forbidden_in_production_ui_only() {
        let call = "fn bad(app: &AppService) {\n    app.repo().list_worklists();\n    app.transport().stop();\n}\n";
        let report = report_for("crates/rv-ui/src/pane.rs", call);
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert!(
            report.errors[0].contains("pane.rs:2:"),
            "{:?}",
            report.errors
        );
        assert!(
            report.errors[0].contains("`.repo()`"),
            "{:?}",
            report.errors
        );
        for nested in [
            "fn bad(app: &AppService) { run(|| app.audio_player().state()); }",
            "fn bad(state: &State) { let _ = state.app().persistence(); }",
        ] {
            assert_eq!(
                report_for("crates/rv-ui/src/pane.rs", nested).errors.len(),
                1,
                "{nested}"
            );
        }
        for allowed in [
            ("crates/rv-ui/src/tests.rs", call),
            ("crates/rv-ui/src/library/tests.rs", call),
            ("crates/rv-ui/src/test_support.rs", call),
            (
                "crates/rv-ui/src/pane.rs",
                "#[cfg(test)]\nfn fixture(app: &AppService) { app.db(); }\n",
            ),
            // Fields, calls with arguments and other names are not handle calls.
            (
                "crates/rv-ui/src/pane.rs",
                "fn ok(s: &S) { s.db; s.repo(1); s.repository(); db(); }",
            ),
            ("crates/rv-app/src/service.rs", call),
        ] {
            assert!(
                report_for(allowed.0, allowed.1).errors.is_empty(),
                "{allowed:?}"
            );
        }
    }

    #[test]
    fn absolute_command_paths_work_in_expression_positions() {
        for source in [
            "fn view() { return ::std :: process :: Command::new(\"ffmpeg\"); }",
            "fn view() { loop { break ::std::process::Command::new(\"ffmpeg\"); } }",
            "fn view() { loop { break 'outer ::std::process::Command::new(\"ffmpeg\"); } }",
            "fn view() { match ::std::process::Command::new(\"ffmpeg\") { _ => () } }",
        ] {
            let report = report_for("crates/rv-ui/src/pane.rs", source);
            assert_eq!(report.errors.len(), 1, "{source}: {:?}", report.errors);
            assert!(report.errors[0].contains("pane.rs:1:"));
        }
    }
}
