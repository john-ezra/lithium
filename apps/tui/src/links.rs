//! The files and web addresses a reply names, as the library tells them. Links are styled in the spans a reply's
//! Markdown draws through its inline hook, and listed directly from the reply's Markdown without rebuilding OpenTUI
//! widgets. A file becomes a link the terminal itself can follow where it is on this machine, and one a click follows
//! wherever it is.

use crate::blocks;
pub use lithium_client::conversation::links::{Target, address, local, within};
use lithium_client::data::ItemId;
use lithium_client::pictures;
use opentui::style::Style;
use opentui::widget::InlineSpan;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Weak;

const READ_AS: Options = Options::ENABLE_TABLES.union(Options::ENABLE_STRIKETHROUGH).union(Options::ENABLE_TASKLISTS);

/// What a reply's hook reads: the thread's folder and whether it is on this machine, for the terminal's own links, and
/// the link chosen.
pub struct LinkContext {
    folder: String,
    here: bool,
    chosen: Option<LinkPlace>,
    look: Style,
}

/// A link by where it shows: its reply, the normalized inline source of the block holding it, and its number there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkPlace {
    pub item: ItemId,
    source: String,
    nth: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundLink {
    pub place: LinkPlace,
    /// In bytes into the reply's text, of the block holding it.
    pub offset: usize,
    pub target: Target,
}

impl LinkContext {
    pub fn new(folder: String, here: bool) -> Self {
        Self { folder, here, chosen: None, look: Style::new() }
    }

    pub fn folder(&self) -> &str {
        &self.folder
    }

    /// Whether the thread's files are on this machine, where its terminal and editor can reach them.
    pub fn here(&self) -> bool {
        self.here
    }

    pub fn choose(&mut self, chosen: Option<LinkPlace>, look: Style) {
        (self.chosen, self.look) = (chosen, look);
    }

    pub fn chosen(&self) -> Option<&LinkPlace> {
        self.chosen.as_ref()
    }

    /// Only the block whose inline source matches `place` is drawn again.
    pub fn holds(place: &LinkPlace, source: &str) -> bool {
        same_source(&place.source, source)
    }
}

/// Extracts every link a reply names directly from its Markdown without invoking OpenTUI's inline hook.
/// Produces [`LinkPlace`] values that match [`LinkContext::holds`] and [`linked`] across paragraphs, headings,
/// lists, blockquotes, tables, bare URLs, inline images, and duplicate paragraphs.
pub fn extract(item: ItemId, markdown: &str, folder: &str) -> Vec<FoundLink> {
    if !markdown.as_bytes().iter().any(|byte| matches!(byte, b'[' | b'`' | b':')) {
        return Vec::new();
    }
    let skipped: Vec<Range<usize>> = if blocks::has_image_syntax(markdown.as_bytes()) {
        pictures::said(markdown).into_iter().filter(|gallery| gallery.alone).map(|gallery| gallery.block).collect()
    } else {
        Vec::new()
    };

    let mut found = Vec::new();
    let mut depth = 0usize;
    let mut skip_depth = 0usize;
    let mut blockquote_depth = 0usize;
    let mut item_depth = 0usize;
    let mut code_block_depth = 0usize;
    let mut within_link = 0usize;
    let mut active_target_link = false;
    let mut leaf: Option<Leaf> = None;

    for (event, range) in Parser::new_ext(markdown, READ_AS).into_offset_iter() {
        if skip_depth > 0 {
            match event {
                Event::Start(_) => skip_depth += 1,
                Event::End(_) => skip_depth -= 1,
                _ => {}
            }
            continue;
        }
        if depth == 0 && matches!(event, Event::Start(_)) && skipped.contains(&range) {
            skip_depth = 1;
            continue;
        }
        match event {
            Event::Start(tag) => {
                depth += 1;
                match tag {
                    Tag::BlockQuote(_) => {
                        flush_leaf(&mut leaf, item, markdown, &mut found);
                        blockquote_depth += 1;
                    }
                    Tag::List(_) => {
                        flush_leaf(&mut leaf, item, markdown, &mut found);
                    }
                    Tag::Item => {
                        flush_leaf(&mut leaf, item, markdown, &mut found);
                        item_depth += 1;
                    }
                    Tag::CodeBlock(_) => {
                        flush_leaf(&mut leaf, item, markdown, &mut found);
                        code_block_depth += 1;
                    }
                    Tag::HtmlBlock | Tag::Table(_) | Tag::TableHead | Tag::TableRow => {
                        flush_leaf(&mut leaf, item, markdown, &mut found);
                    }
                    Tag::Paragraph | Tag::Heading { .. } => {
                        flush_leaf(&mut leaf, item, markdown, &mut found);
                        leaf = Some(Leaf::new(blockquote_depth, false));
                    }
                    Tag::TableCell => {
                        flush_leaf(&mut leaf, item, markdown, &mut found);
                        leaf = Some(Leaf::new(blockquote_depth, true));
                    }
                    Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } if code_block_depth == 0 => {
                        let current = ensure_leaf(&mut leaf, item_depth, blockquote_depth);
                        if let Some(current) = current {
                            current.record_span(&range);
                            if within_link == 0 {
                                if let Some(target) =
                                    lithium_client::conversation::links::target(Some(&dest_url), None, folder)
                                {
                                    current.push_target(target);
                                    active_target_link = true;
                                } else {
                                    active_target_link = false;
                                }
                            }
                        }
                        within_link += 1;
                    }
                    Tag::Emphasis | Tag::Strong | Tag::Strikethrough if code_block_depth == 0 => {
                        if let Some(current) = ensure_leaf(&mut leaf, item_depth, blockquote_depth) {
                            current.record_span(&range);
                        }
                    }
                    _ => {}
                }
            }
            Event::End(end) => {
                depth -= 1;
                match end {
                    TagEnd::BlockQuote(_) => {
                        flush_leaf(&mut leaf, item, markdown, &mut found);
                        blockquote_depth = blockquote_depth.saturating_sub(1);
                    }
                    TagEnd::Item => {
                        flush_leaf(&mut leaf, item, markdown, &mut found);
                        item_depth = item_depth.saturating_sub(1);
                    }
                    TagEnd::CodeBlock => {
                        code_block_depth = code_block_depth.saturating_sub(1);
                    }
                    TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::TableCell => {
                        flush_leaf(&mut leaf, item, markdown, &mut found);
                    }
                    TagEnd::Link | TagEnd::Image if code_block_depth == 0 => {
                        within_link = within_link.saturating_sub(1);
                        if within_link == 0 {
                            active_target_link = false;
                        }
                    }
                    _ => {}
                }
            }
            Event::Code(code) if code_block_depth == 0 => {
                if let Some(current) = ensure_leaf(&mut leaf, item_depth, blockquote_depth) {
                    current.record_span(&range);
                    if within_link == 0 {
                        match lithium_client::conversation::links::target(None, Some(&code), folder) {
                            Some(target) => current.push_target(target),
                            None => current.non_link_text(&code),
                        }
                    } else if !active_target_link {
                        current.non_link_text(&code);
                    }
                }
            }
            Event::Text(text) if code_block_depth == 0 => {
                if let Some(current) = ensure_leaf(&mut leaf, item_depth, blockquote_depth) {
                    current.record_span(&range);
                    if within_link == 0 {
                        scan_bare_urls(&text, |piece, is_url| {
                            if is_url && let Some(target) = address(piece) {
                                current.push_target(target);
                            } else {
                                current.non_link_text(piece);
                            }
                        });
                    } else if !active_target_link {
                        current.non_link_text(&text);
                    }
                }
            }
            Event::InlineHtml(html) if code_block_depth == 0 => {
                if let Some(current) = ensure_leaf(&mut leaf, item_depth, blockquote_depth) {
                    current.record_span(&range);
                    if within_link == 0 || !active_target_link {
                        current.non_link_text(&html);
                    }
                }
            }
            Event::SoftBreak | Event::HardBreak if code_block_depth == 0 => {
                if let Some(current) = ensure_leaf(&mut leaf, item_depth, blockquote_depth) {
                    current.record_span(&range);
                }
            }
            Event::Rule => flush_leaf(&mut leaf, item, markdown, &mut found),
            _ => {}
        }
    }
    flush_leaf(&mut leaf, item, markdown, &mut found);
    found
}

struct Leaf {
    span: Option<Range<usize>>,
    blockquote_depth: usize,
    table_cell: bool,
    links: Vec<Target>,
    before: Option<Target>,
}

impl Leaf {
    fn new(blockquote_depth: usize, table_cell: bool) -> Self {
        Self { span: None, blockquote_depth, table_cell, links: Vec::new(), before: None }
    }

    fn record_span(&mut self, range: &Range<usize>) {
        self.span = Some(match &self.span {
            Some(existing) => existing.start.min(range.start)..existing.end.max(range.end),
            None => range.clone(),
        });
    }

    fn push_target(&mut self, target: Target) {
        if self.before.as_ref() != Some(&target) {
            self.links.push(target.clone());
        }
        self.before = Some(target);
    }

    fn non_link_text(&mut self, text: &str) {
        if !text.trim().is_empty() {
            self.before = None;
        }
    }
}

fn ensure_leaf(leaf: &mut Option<Leaf>, item_depth: usize, blockquote_depth: usize) -> Option<&mut Leaf> {
    if leaf.is_none() && item_depth > 0 {
        *leaf = Some(Leaf::new(blockquote_depth, false));
    }
    leaf.as_mut()
}

fn flush_leaf(leaf: &mut Option<Leaf>, item: ItemId, markdown: &str, found: &mut Vec<FoundLink>) {
    let Some(leaf) = leaf.take() else { return };
    if leaf.links.is_empty() {
        return;
    }
    let Some(span) = leaf.span else { return };
    let source = clean_inline_source(&markdown[span.start..span.end], leaf.blockquote_depth, leaf.table_cell);
    let offset = span.start;
    for (nth, target) in leaf.links.into_iter().enumerate() {
        found.push(FoundLink { place: LinkPlace { item, source: source.clone(), nth }, offset, target });
    }
}

fn clean_inline_source(raw: &str, blockquote_depth: usize, table_cell: bool) -> String {
    let mut out = String::with_capacity(raw.len());
    for (idx, mut line) in raw.lines().enumerate() {
        if idx > 0 {
            out.push('\n');
            for _ in 0..blockquote_depth {
                let trimmed = line.trim_start_matches([' ', '\t']);
                let Some(rest) = trimmed.strip_prefix('>') else { break };
                line = rest;
            }
        }
        let trimmed = line.trim();
        if table_cell && trimmed.contains(r"\|") {
            out.push_str(&trimmed.replace(r"\|", "|"));
        } else {
            out.push_str(trimmed);
        }
    }
    out
}

fn same_source(normalized: &str, raw: &str) -> bool {
    normalized == raw || normalized.lines().eq(raw.lines().map(str::trim))
}

fn scan_bare_urls(mut text: &str, mut visit: impl FnMut(&str, bool)) {
    while let Some(at) = find_http_scheme(text) {
        let valid_before = at == 0
            || text[..at]
                .chars()
                .next_back()
                .is_some_and(|ch| ch.is_whitespace() || matches!(ch, '(' | '[' | '*' | '_' | '~'));
        let candidate = &text[at..];
        let raw_end = candidate.find(|ch: char| ch.is_whitespace() || ch == '<').unwrap_or(candidate.len());
        let url_end = if valid_before { trim_url_end(&candidate[..raw_end]) } else { 0 };
        let scheme_len = if candidate.starts_with("https://") { 8 } else { 7 };
        if url_end > scheme_len && has_domain(&candidate[scheme_len..url_end]) {
            if at > 0 {
                visit(&text[..at], false);
            }
            visit(&candidate[..url_end], true);
            text = &candidate[url_end..];
        } else {
            let advance = at + scheme_len;
            visit(&text[..advance], false);
            text = &text[advance..];
        }
    }
    if !text.is_empty() {
        visit(text, false);
    }
}

fn find_http_scheme(text: &str) -> Option<usize> {
    let mut offset = 0;
    while let Some(pos) = text[offset..].find("http") {
        let start = offset + pos;
        let rest = &text[start..];
        if rest.starts_with("http://") || rest.starts_with("https://") {
            return Some(start);
        }
        offset = start + 4;
    }
    None
}

fn trim_url_end(raw: &str) -> usize {
    let mut s = raw;
    while let Some(last) = s.chars().next_back() {
        let strip = match last {
            '?' | '!' | '.' | ',' | ':' | '*' | '_' | '~' | '\'' | '"' | ';' => true,
            ')' => s.bytes().filter(|&b| b == b')').count() > s.bytes().filter(|&b| b == b'(').count(),
            ']' => s.bytes().filter(|&b| b == b']').count() > s.bytes().filter(|&b| b == b'[').count(),
            '}' => s.bytes().filter(|&b| b == b'}').count() > s.bytes().filter(|&b| b == b'{').count(),
            _ => false,
        };
        if strip {
            s = &s[..s.len() - last.len_utf8()];
        } else {
            break;
        }
    }
    s.len()
}

fn has_domain(rest: &str) -> bool {
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.split(':').next().unwrap_or(host);
    !host.is_empty() && !host.starts_with('.') && !host.ends_with('.') && (host.contains('.') || host == "localhost")
}

/// A reply's inline hook: each link found is a link the terminal can follow, or none where it could not, and the link
/// chosen is marked. Pieces of one link, such as a label partly bold, are one link.
pub fn linked(
    linking: &Weak<RefCell<LinkContext>>,
    item: ItemId,
    pieces: Vec<InlineSpan>,
    source: &str,
) -> Vec<InlineSpan> {
    let Some(linking) = linking.upgrade() else { return pieces };
    let Ok(linking) = linking.try_borrow() else { return pieces };
    let chosen = linking.chosen.as_ref().filter(|chosen| chosen.item == item && same_source(&chosen.source, source));
    let mut links = 0;
    let mut before: Option<Target> = None;
    let mut linked = Vec::with_capacity(pieces.len());
    for mut piece in pieces {
        let target = of(&piece, &linking.folder);
        // OpenTUI writes a Markdown link's text and its address apart, a space between them that holds no link.
        if target.is_none() && piece.span.content.trim().is_empty() {
            linked.push(piece);
            continue;
        }
        if let Some(target) = &target {
            if before.as_ref() != Some(target) {
                links += 1;
            }
            piece.span.link = match target {
                Target::Web(url) | Target::PullRequest { url, .. } => Some(url.clone().into()),
                Target::File { path, .. } => linking.here.then(|| file_url(path).into()),
            };
            piece.target = for_click(target);
            if chosen.is_some_and(|chosen| chosen.nth == links - 1) {
                piece.span.style = piece.span.style.patch(linking.look);
            }
        }
        before = target;
        linked.push(piece);
    }
    linked
}

/// What the piece names, as the library reads a link or a code span.
fn of(piece: &InlineSpan, folder: &str) -> Option<Target> {
    let code = (piece.span.link.is_none() && piece.code).then(|| piece.span.content.trim_matches('`'));
    lithium_client::conversation::links::target(piece.span.link.as_deref(), code, folder)
}

/// What a file's span carries for a click to read, since the terminal's link cannot say it: that names no line, and a
/// thread on another machine has none. The line comes first, nought where none is named, as a path may hold anything.
fn for_click(target: &Target) -> Option<String> {
    match target {
        Target::File { path, line } => Some(format!("{}:{path}", line.unwrap_or(0))),
        Target::PullRequest { .. } | Target::Web(_) => None,
    }
}

/// The file a span carries [`for_click`].
pub fn from_click(span: &str) -> Option<Target> {
    let (line, path) = span.split_once(':')?;
    Some(Target::File { path: path.to_owned(), line: line.parse().ok().filter(|line| *line > 0) })
}

/// A path [`lithium_client::addresses::file`] spells, on this machine, as the terminal's own links name one.
fn file_url(path: &str) -> String {
    let absolute = local(path);
    let mut url = "file://".to_owned();
    for byte in absolute.to_string_lossy().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => url.push(byte as char),
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentui::prelude::*;
    use opentui::testing::TestApp;
    use std::rc::Rc;

    /// Pure-Rust link extraction must stay in lockstep with OpenTUI's inline hook and `LinkContext::holds`,
    /// otherwise choosing a link silently highlights the wrong block or nothing at all.
    #[test]
    fn extracted_links_match_opentui_and_highlight_when_chosen() {
        let sample = "\
# Heading with `src/a.rs` and [Docs](https://example.com)

Setext with `src/setext.rs`
===

Plain paragraph with [Notes](./notes.md), `src/main.rs:12`,
wrapped line with https://bare.example.com/path and <https://auto.example.com>.

Paragraph with [**bold** label](src/bold.rs) and [same](src/x.rs) [same2](src/x.rs).

> Quoted line 1 with `src/q1.rs`
> Quoted line 2 with [q2](src/q2.rs)

> > Deep quote 1 `src/dq1.rs`
> > Deep quote 2 [dq2](src/dq2.rs)

- Bullet 1 with `src/l1.rs`
  continued with [l2](src/l2.rs)
- [x] Task item with `src/task.rs`

1. Ordered item with [ord](src/ord.rs)

| Col A | Col B |
|---|---|
| `src/t1.rs` | [t2](src/t2.rs) and `src/t3.rs` |
| escaped \\| pipe `src/t4.rs` | https://table.example.com |

![Image alt](pic.png)

Paragraph with ![inline pic](pic2.png) and `src/after_pic.rs`.

Duplicate paragraph with `src/dup.rs`.

Duplicate paragraph with `src/dup.rs`.

```rust
// code block `src/ignored.rs` https://ignored.example.com
```

Ref link [RefLabel][r1].

[r1]: https://ref.example.com
";
        let folder = "/home/someone/project";
        let item_id = ItemId(1);
        let extracted = extract(item_id, sample, folder);

        let app = TestApp::new(120, 80);
        let streamed = blocks::read_pictures(sample, true);
        let linking = Rc::new(RefCell::new(LinkContext::new(folder.to_owned(), true)));
        let doc = Markdown::new(&app).syntax_theme(crate::theme::syntax());
        let hook_targets = Rc::new(RefCell::new(Vec::<Target>::new()));
        let highlighted = Rc::new(RefCell::new(0usize));
        {
            let linking_weak = Rc::downgrade(&linking);
            let hook_targets = hook_targets.clone();
            let highlighted = highlighted.clone();
            doc.inline_hook(move |spans, cx| {
                let out = linked(&linking_weak, item_id, spans, cx.source);
                let mut prev: Option<Target> = None;
                for span in &out {
                    if span.span.style.bg == Some(Color::RED) {
                        *highlighted.borrow_mut() += 1;
                    }
                    let target = span
                        .target
                        .as_deref()
                        .and_then(from_click)
                        .or_else(|| span.span.link.as_deref().and_then(address));
                    if target.is_none() && span.span.content.trim().is_empty() {
                        continue;
                    }
                    if let Some(target) = &target
                        && prev.as_ref() != Some(target)
                    {
                        hook_targets.borrow_mut().push(target.clone());
                    }
                    prev = target;
                }
                out
            });
        }
        doc.set_markdown(&*streamed.drawn);
        app.root().add(&doc);
        app.render();

        hook_targets.borrow_mut().clear();
        doc.rerun_inline_hook(|_| true);
        let extracted_targets: Vec<Target> = extracted.iter().map(|found| found.target.clone()).collect();
        assert_eq!(extracted_targets, *hook_targets.borrow());

        for found in &extracted {
            *highlighted.borrow_mut() = 0;
            linking.borrow_mut().choose(Some(found.place.clone()), Style::new().bg(Color::RED));
            doc.rerun_inline_hook(|source| LinkContext::holds(&found.place, source));
            assert!(*highlighted.borrow() > 0, "link {:?} failed to highlight", found.target);
        }
    }
}
