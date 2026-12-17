//! Code colored by its language, through OpenTUI's tree-sitter highlighter, in the colors [`theme::syntax`] holds.
//! Every grammar is compiled into the interface, and each is made ready the first time its language shows.

use crate::theme;
use opentui::style::Span;
use opentui::syntax::{self, Capture, Grammar, filetype_for_path};
use std::ops::Range;
use std::sync::Once;

/// The grammars carried beyond those OpenTUI bundles, under the names its tables give their languages. Registering
/// again would set aside the grammars made ready, so only the first call does it.
pub fn register() {
    static REGISTERED: Once = Once::new();
    REGISTERED.call_once(register_all);
}

type GrammarFn = fn() -> Grammar;

fn register_all() {
    let grammars: [(&str, GrammarFn); 14] = [
        ("bash", || Grammar::new(tree_sitter_bash::LANGUAGE, tree_sitter_bash::HIGHLIGHT_QUERY)),
        ("c", || Grammar::new(tree_sitter_c::LANGUAGE, tree_sitter_c::HIGHLIGHT_QUERY)),
        // C++'s query adds to C's, and the later of two patterns wins.
        ("cpp", || {
            let query = [tree_sitter_c::HIGHLIGHT_QUERY, tree_sitter_cpp::HIGHLIGHT_QUERY].concat();
            Grammar::new(tree_sitter_cpp::LANGUAGE, query)
        }),
        ("css", || Grammar::new(tree_sitter_css::LANGUAGE, tree_sitter_css::HIGHLIGHTS_QUERY)),
        ("go", || Grammar::new(tree_sitter_go::LANGUAGE, tree_sitter_go::HIGHLIGHTS_QUERY)),
        ("html", || {
            Grammar::new(tree_sitter_html::LANGUAGE, tree_sitter_html::HIGHLIGHTS_QUERY)
                .injections(tree_sitter_html::INJECTIONS_QUERY)
        }),
        ("java", || Grammar::new(tree_sitter_java::LANGUAGE, tree_sitter_java::HIGHLIGHTS_QUERY)),
        ("json", || Grammar::new(tree_sitter_json::LANGUAGE, tree_sitter_json::HIGHLIGHTS_QUERY)),
        ("lua", || Grammar::new(tree_sitter_lua::LANGUAGE, tree_sitter_lua::HIGHLIGHTS_QUERY)),
        ("python", || Grammar::new(tree_sitter_python::LANGUAGE, tree_sitter_python::HIGHLIGHTS_QUERY)),
        ("ruby", || Grammar::new(tree_sitter_ruby::LANGUAGE, tree_sitter_ruby::HIGHLIGHTS_QUERY)),
        ("swift", || Grammar::new(tree_sitter_swift::LANGUAGE, tree_sitter_swift::HIGHLIGHTS_QUERY)),
        ("toml", || Grammar::new(tree_sitter_toml_ng::LANGUAGE, tree_sitter_toml_ng::HIGHLIGHTS_QUERY)),
        ("yaml", || Grammar::new(tree_sitter_yaml::LANGUAGE, tree_sitter_yaml::HIGHLIGHTS_QUERY)),
    ];
    for (filetype, grammar) in grammars {
        syntax::register_lazy(filetype, move || grammar().compile().ok());
    }
    // Names code fences use that OpenTUI's tables do not know.
    for (alias, filetype) in [("shell", "bash"), ("shellscript", "bash"), ("golang", "go"), ("jsonc", "json")] {
        syntax::register_alias(alias, filetype);
    }
}

/// `text` colored as the language `named` says, a line of spans for each of its lines: `named` is a language as a code
/// fence names one, or a file's name or path. Where no grammar knows it, each line comes back whole and plain, in the
/// color of the text it is drawn in.
pub fn lines(text: &str, named: &str) -> Vec<Vec<Span<'static>>> {
    let theme = theme::syntax();
    let captured = captured_lines(text, named);
    let captures =
        |line: usize| captured.as_ref().and_then(|captured| captured.get(line)).map_or(&[][..], Vec::as_slice);
    let lines = line_ranges(text).into_iter().enumerate();
    lines.map(|(line, range)| syntax::spans(&text[range], captures(line), &theme)).collect()
}

/// What colors each line of `text`, as [`lines`] colors it, from the line's own start, or `None` where no grammar
/// knows the language. It holds no colors, so it may be found apart from the interface and drawn through [`colored`] in
/// whichever theme shows then.
pub fn captured_lines(text: &str, named: &str) -> Option<Vec<Vec<Capture>>> {
    let lines = line_ranges(text);
    let mut captured = vec![Vec::new(); lines.len()];
    for capture in captures(text, named)? {
        let first = lines.partition_point(|range| range.start <= capture.start) - 1;
        for (line, range) in lines.iter().enumerate().skip(first).take_while(|(_, range)| range.start < capture.end) {
            let cut = |at: usize| at.clamp(range.start, range.end) - range.start;
            let (start, end) = (cut(capture.start), cut(capture.end));
            if start < end {
                captured[line].push(Capture { start, end, ..capture });
            }
        }
    }
    Some(captured)
}

/// A line colored by its captures from [`captured_lines`].
pub fn colored(line: &str, captures: &[Capture]) -> Vec<Span<'static>> {
    syntax::spans(line, captures, &theme::syntax())
}

fn line_ranges(text: &str) -> Vec<Range<usize>> {
    let starts: Vec<usize> = [0].into_iter().chain(text.match_indices('\n').map(|(at, _)| at + 1)).collect();
    let ends = starts.iter().skip(1).map(|next| next - 1).chain([text.len()]);
    starts.iter().zip(ends).map(|(start, end)| *start..end).collect()
}

fn captures(text: &str, named: &str) -> Option<Vec<Capture>> {
    match filetype_for_path(named) {
        Some(filetype) => syntax::highlights(text, filetype),
        None => syntax::highlights(text, named),
    }
}
