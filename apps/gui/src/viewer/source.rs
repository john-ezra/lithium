//! Source: the file's lines, numbered, in the monospace face, colored as its language says through the kit's
//! tree-sitter grammars in Lithium's code colors, as code in a reply is. A long line wraps, numbered on its first row.
//! The rows are a list that lays out only those in sight, so even a large file costs a screenful to draw. Their text
//! is selected with the mouse and copied, the numbers beside it not, as [`crate::selecting`] says.

use super::Viewer;
use crate::find_line::marked;
use crate::look::{CODE, LINE, Look, MARGIN, UNIT};
use crate::selecting::Selecting;
use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Context, HighlightStyle, IntoElement, ListAlignment, ListOffset, ListState, ParentElement, Styled,
    StyledText, Task, Window, combine_highlights, div, list, px,
};
use gpui_component::highlighter::{HighlightTheme, SyntaxHighlighter};
use gpui_component::input::Rope;
use lithium_client::viewer::{FileText, Scroll, shown_at};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

/// Lines highlighted in a single tree-sitter query pass and cached together.
const HIGHLIGHT_CHUNK_LINES: usize = 128;

/// Maximum cached chunks per viewer before clearing, bounding memory on very large files.
const MAX_CACHED_CHUNKS: usize = 64;

type LineSpans = Vec<(Range<usize>, HighlightStyle)>;

#[derive(Default)]
struct LineHighlightCache {
    theme: Option<Arc<HighlightTheme>>,
    chunks: HashMap<usize, Vec<LineSpans>>,
}

impl LineHighlightCache {
    fn clear(&mut self) {
        self.theme = None;
        self.chunks.clear();
    }

    fn spans_for(
        &mut self,
        file: &FileText,
        colors: &SyntaxHighlighter,
        theme: &Arc<HighlightTheme>,
        line: usize,
    ) -> &[(Range<usize>, HighlightStyle)] {
        if line >= file.count() {
            return &[];
        }
        if !self.theme.as_ref().is_some_and(|cached| Arc::ptr_eq(cached, theme)) {
            self.chunks.clear();
            self.theme = Some(theme.clone());
        }
        let chunk_ix = line / HIGHLIGHT_CHUNK_LINES;
        let offset = line - chunk_ix * HIGHLIGHT_CHUNK_LINES;
        if !self.chunks.contains_key(&chunk_ix) {
            if self.chunks.len() >= MAX_CACHED_CHUNKS {
                self.chunks.clear();
            }
            let first = chunk_ix * HIGHLIGHT_CHUNK_LINES;
            let end = (first + HIGHLIGHT_CHUNK_LINES).min(file.count());
            let chunk_bytes = file.bytes(first).start..file.bytes(end - 1).end;
            let styles = colors.styles(&chunk_bytes, &**theme);
            let chunk = split_chunk_styles(file, first..end, styles);
            self.chunks.insert(chunk_ix, chunk);
        }
        self.chunks.get(&chunk_ix).and_then(|chunk| chunk.get(offset)).map_or(&[], Vec::as_slice)
    }
}

/// Splits one chunk's syntax spans across its lines, converting file byte offsets to each line's shown byte offsets.
fn split_chunk_styles(
    file: &FileText,
    lines: Range<usize>,
    styles: Vec<(Range<usize>, HighlightStyle)>,
) -> Vec<LineSpans> {
    let mut chunk_lines = Vec::with_capacity(lines.len());
    let mut styles = styles.into_iter().peekable();
    for number in lines {
        let bytes = file.bytes(number);
        let raw = &file.text()[bytes.clone()];
        let ascii_plain = raw.bytes().all(|byte| (0x20..0x7f).contains(&byte));
        let mut raw_cursor = 0usize;
        let mut shown_cursor = 0usize;
        let mut to_shown = |offset: usize| -> usize {
            if ascii_plain {
                return offset;
            }
            if offset >= raw_cursor {
                shown_cursor += shown_at(&raw[raw_cursor..], offset - raw_cursor);
                raw_cursor = offset;
                shown_cursor
            } else {
                shown_at(raw, offset)
            }
        };
        let mut line_spans = Vec::new();
        while let Some((range, style)) = styles.peek() {
            if range.end <= bytes.start || range.is_empty() {
                styles.next();
                continue;
            }
            if range.start >= bytes.end {
                break;
            }
            let raw_from = range.start.max(bytes.start) - bytes.start;
            let raw_to = range.end.min(bytes.end) - bytes.start;
            let style = *style;
            let crosses_line = range.end > bytes.end;
            if raw_from < raw_to && style != HighlightStyle::default() {
                let from = to_shown(raw_from);
                let to = to_shown(raw_to);
                if from < to {
                    line_spans.push((from..to, style));
                }
            }
            if crosses_line {
                break;
            }
            styles.next();
        }
        chunk_lines.push(line_spans);
    }
    chunk_lines
}

pub(super) struct Source {
    list: ListState,
    /// What colors the file, once found apart from the app; until then it shows in one color.
    colors: Option<Arc<SyntaxHighlighter>>,
    coloring: Option<Task<()>>,
    /// Per-chunk syntax spans cached across frames so scrolling and repaints avoid per-line tree-sitter queries.
    cache: RefCell<LineHighlightCache>,
    /// A line, counted from nothing, to bring into sight once the rows are laid out: with a third of them above it,
    /// or with `top`, at the top.
    reveal: Option<(usize, bool)>,
    /// Of the file as last read.
    selecting: Selecting,
}

impl Source {
    pub fn new(cx: &mut Context<Viewer>) -> Self {
        let (list, selecting) = (ListState::new(0, ListAlignment::Top, px(400.)), selecting("".into(), cx));
        Self {
            list,
            colors: None,
            coloring: None,
            cache: RefCell::new(LineHighlightCache::default()),
            reveal: None,
            selecting,
        }
    }

    /// The file read, or read again, where the rows were. Colored apart from the app, since a large file takes a
    /// second to parse, where it is small enough to color.
    pub fn read(&mut self, file: &FileText, path: &str, cx: &mut Context<Viewer>) {
        let top = self.list.logical_scroll_top();
        self.list.reset(file.count());
        self.list.scroll_to(ListOffset { item_ix: top.item_ix.min(file.count() - 1), ..top });
        (self.colors, self.coloring) = (None, None);
        self.cache.borrow_mut().clear();
        self.selecting = selecting(file.text().clone(), cx);
        if !file.formatted() {
            return;
        }
        let (text, language) = (file.text().clone(), language(path));
        let parsing = cx.background_spawn(async move {
            let mut colors = SyntaxHighlighter::new(language);
            colors.update(None, &Rope::from_str(&text), None);
            colors
        });
        self.coloring = Some(cx.spawn(async move |viewer, cx| {
            let colors = parsing.await;
            let _ = viewer.update(cx, |viewer, cx| {
                viewer.rows.colors = Some(Arc::new(colors));
                viewer.rows.cache.borrow_mut().clear();
                cx.notify();
            });
        }));
    }

    /// What is selected, as the file has it.
    pub fn selected(&self, cx: &App) -> Option<String> {
        self.selecting.selected(cx)
    }

    /// The first line shown, counted from nothing.
    pub fn top(&self) -> usize {
        self.list.logical_scroll_top().item_ix
    }

    /// Whether the line shows whole: neither the first, where its first rows are scrolled away, nor the last, which
    /// may be cut.
    pub fn shows_whole(&self, line: usize) -> bool {
        let (Some(bounds), sight) = (self.list.bounds_for_item(line), self.list.viewport_bounds()) else {
            return false;
        };
        bounds.top() >= sight.top() && bounds.bottom() <= sight.bottom()
    }

    /// Into sight, with a third of the rows above it where the file goes on that far.
    pub fn bring(&mut self, line: usize) {
        self.reveal = Some((line, false));
    }

    /// To the top of the rows.
    pub fn bring_to_top(&mut self, line: usize) {
        self.reveal = Some((line, true));
    }

    pub fn scroll(&self, scroll: Scroll) {
        let page = self.list.viewport_bounds().size.height.max(LINE);
        match scroll {
            Scroll::Row(down) => self.list.scroll_by(if down { LINE } else { -LINE }),
            Scroll::Page(down) => self.list.scroll_by(if down { page } else { -page }),
            Scroll::Start => self.list.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.) }),
            Scroll::End => self.list.scroll_to_end(),
        }
    }

    /// The line asked for brought into sight, once the rows have been laid out and their height is known.
    fn reveal(&mut self, window: &mut Window, cx: &mut Context<Viewer>) {
        let Some((line, top)) = self.reveal else { return };
        let height = self.list.viewport_bounds().size.height;
        if height <= px(0.) {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            return;
        }
        self.reveal = None;
        let above = if top { 0 } else { (height / LINE / 3.) as usize };
        let line = line.min(self.list.item_count().saturating_sub(1));
        self.list.scroll_to(ListOffset { item_ix: line.saturating_sub(above), offset_in_item: px(0.) });
    }

    pub fn render(&mut self, window: &mut Window, cx: &mut Context<Viewer>) -> impl IntoElement + use<> {
        self.reveal(window, cx);
        let look = Look::global(cx);
        let row = cx.processor(|viewer: &mut Viewer, number: usize, _window, cx| {
            row(viewer, number, cx).unwrap_or_else(|| div().into_any_element())
        });
        let rows = list(self.list.clone(), move |number, window, cx| row(number, window, cx)).size_full();
        div()
            .size_full()
            .py(UNIT * 2.)
            .font_family(look.mono.clone())
            .text_size(CODE)
            .line_height(LINE)
            .child(self.selecting.over(rows, &self.list))
    }
}

/// The selection of a file's text, which copies its bytes as they are.
fn selecting(text: Arc<str>, cx: &mut Context<Viewer>) -> Selecting {
    Selecting::new(text, |text, chosen| text[chosen.bytes.clone()].to_owned(), cx)
}

/// A line of the file: its number, and its text in its colors, with what find found marked.
fn row(viewer: &Viewer, number: usize, cx: &App) -> Option<gpui::AnyElement> {
    let file = viewer.file()?;
    let look = Look::global(cx);
    let (colors, tones) = (look.colors, look.tones);
    let bytes = file.bytes(number);
    let shown = file.line(number);
    let syntax: Vec<_> = viewer.rows.colors.as_ref().map_or_else(Vec::new, |colors| {
        let theme = gpui_component::Theme::global(cx).highlight_theme.clone();
        viewer.rows.cache.borrow_mut().spans_for(file, colors, &theme, number).to_vec()
    });
    let highlights: Vec<_> = match &viewer.find {
        Some(find) => {
            let (ranges, active) = find.finding.in_line(file, number);
            let stepped = active.and_then(|at| ranges.get(at).cloned());
            let found: Vec<(Range<usize>, HighlightStyle)> =
                ranges.into_iter().enumerate().map(|(at, range)| (range, marked(active == Some(at), cx))).collect();
            // GPUI merges overlapping styles in no set order, so the match stepped to takes its ink over the code's colors here.
            let ink = marked(true, cx).color;
            combine_highlights(syntax, found)
                .filter(|(range, _)| !range.is_empty())
                .map(|(range, mut style)| {
                    if stepped.as_ref().is_some_and(|active| active.contains(&range.start)) {
                        style.color = ink;
                    }
                    (range, style)
                })
                .collect()
        }
        None => syntax,
    };
    let text = StyledText::new(shown).with_highlights(highlights);
    let text = viewer.rows.selecting.line(bytes, None, text, viewer.rows.selecting.chosen(cx).as_ref());
    let here = viewer.line.is_some_and(|line| line as usize == number + 1);
    let digits = file.count().to_string().len();
    let element = div()
        .w_full()
        .flex()
        .px(MARGIN)
        .when(here, |row| row.bg(tones.chosen))
        .child(
            div()
                .flex_none()
                .pr(UNIT * 4.)
                .text_color(if here { colors.foreground } else { tones.note })
                .child(format!("{:>digits$}", number + 1)),
        )
        .child(div().flex_1().min_w_0().min_h(LINE).text_color(tones.rest).child(text));
    Some(element.into_any_element())
}

/// The name the kit's grammars know a file's language by, from its name, as the terminal's toolkit reads one. A
/// language no grammar knows shows in one color.
fn language(path: &str) -> &'static str {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_lowercase();
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    match (name.as_str(), extension) {
        (".bashrc" | ".bash_profile" | ".profile" | ".zshrc" | ".zprofile", _) => "bash",
        (_, "sh" | "bash" | "zsh") => "bash",
        (_, "c" | "h") => "c",
        (_, "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx") => "cpp",
        (_, "css" | "scss") => "css",
        (_, "go") => "go",
        (_, "html" | "htm") => "html",
        (_, "java") => "java",
        (_, "js" | "mjs" | "cjs" | "jsx") => "javascript",
        (_, "json" | "jsonc") => "json",
        (_, "lua") => "lua",
        (_, "md" | "markdown" | "mdown" | "mkd" | "mdx") => "markdown",
        (_, "py" | "pyi") => "python",
        (_, "rb") => "ruby",
        (_, "rs") => "rust",
        (_, "swift") => "swift",
        (_, "toml") => "toml",
        (_, "tsx") => "tsx",
        (_, "ts" | "mts" | "cts") => "typescript",
        (_, "yaml" | "yml") => "yaml",
        (_, "zig") => "zig",
        _ => "text",
    }
}

/// A piece of code apart from a file, as the metadata Preview shows above a Markdown file, parsed as `language`.
pub(super) fn parsed(text: &str, language: &str) -> SyntaxHighlighter {
    let mut colors = SyntaxHighlighter::new(language);
    colors.update(None, &Rope::from_str(text), None);
    colors
}

/// The code `colors` parsed, in its colors.
pub(super) fn colored(text: &str, colors: &SyntaxHighlighter, cx: &App) -> StyledText {
    let theme = gpui_component::Theme::global(cx).highlight_theme.clone();
    let styles = colors.styles(&(0..text.len()), &*theme);
    StyledText::new(text.to_owned()).with_highlights(styles.into_iter().filter(|(range, _)| !range.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chunked syntax highlighting must match per-line queries byte for byte across tabs, carriage returns, DEL and C1
    /// control characters, UTF-8, empty lines, and multiline block comments that cross the 128-line chunk boundary.
    #[test]
    fn chunk_highlight_matches_per_line_across_boundaries() {
        let mut text = String::new();
        for i in 0..123 {
            text.push_str(&format!("\tlet v_{i} = \"café\u{7}_{i}\"; // note {i}\n"));
        }
        text.push_str("let del = \"a\u{7f}b\"; // DEL control\r\n");
        text.push_str("let c1 = \"x\u{85}y\"; // C1 control\n");
        text.push_str("/* block comment\n");
        text.push('\n');
        text.push_str("\tinside comment across chunk boundary\n");
        text.push_str("still inside chunk 1\n");
        text.push_str("*/\n");
        text.push_str("pub fn after_comment(x: usize) -> usize { x + 1 }\n");

        let file = FileText::new(&text);
        let mut colors = SyntaxHighlighter::new("rust");
        colors.update(None, &Rope::from_str(file.text()), None);
        let dark: Arc<HighlightTheme> = HighlightTheme::default_dark().clone();
        let light: Arc<HighlightTheme> = HighlightTheme::default_light().clone();
        let mut cache = LineHighlightCache::default();

        let expected_for = |theme: &HighlightTheme, number: usize| -> LineSpans {
            let bytes = file.bytes(number);
            let raw = &file.text()[bytes.clone()];
            let at = |byte: usize| shown_at(raw, byte.clamp(bytes.start, bytes.end) - bytes.start);
            colors
                .styles(&bytes, theme)
                .into_iter()
                .filter_map(|(range, style)| {
                    let span = at(range.start)..at(range.end);
                    (!span.is_empty() && style != HighlightStyle::default()).then_some((span, style))
                })
                .collect()
        };

        for number in [0, 122, 123, 124, 125, 126, 127, 128, 129, 130] {
            let expected = expected_for(&dark, number);
            assert_eq!(cache.spans_for(&file, &colors, &dark, number), expected.as_slice(), "line {number}");
        }

        // Switching the highlight theme Arc must invalidate cached chunks and yield the new theme's exact styles.
        let dark_spans = cache.spans_for(&file, &colors, &dark, 130).to_vec();
        let expected_light = expected_for(&light, 130);
        let light_spans = cache.spans_for(&file, &colors, &light, 130).to_vec();
        assert_eq!(light_spans, expected_light);
        assert_ne!(light_spans, dark_spans);
    }
}
