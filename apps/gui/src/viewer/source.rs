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
use gpui_component::highlighter::SyntaxHighlighter;
use gpui_component::input::Rope;
use lithium_client::viewer::{FileText, Scroll, shown_at};
use std::sync::Arc;

pub(super) struct Source {
    list: ListState,
    /// What colors the file, once found apart from the app; until then it shows in one color.
    colors: Option<Arc<SyntaxHighlighter>>,
    coloring: Option<Task<()>>,
    /// A line, counted from nothing, to bring into sight once the rows are laid out: with a third of them above it,
    /// or with `top`, at the top.
    reveal: Option<(usize, bool)>,
    /// Of the file as last read.
    selecting: Selecting,
}

impl Source {
    pub fn new(cx: &mut Context<Viewer>) -> Self {
        let (list, selecting) = (ListState::new(0, ListAlignment::Top, px(400.)), selecting("".into(), cx));
        Self { list, colors: None, coloring: None, reveal: None, selecting }
    }

    /// The file read, or read again, where the rows were. Colored apart from the app, since a large file takes a
    /// second to parse, where it is small enough to color.
    pub fn read(&mut self, file: &FileText, path: &str, cx: &mut Context<Viewer>) {
        let top = self.list.logical_scroll_top();
        self.list.reset(file.count());
        self.list.scroll_to(ListOffset { item_ix: top.item_ix.min(file.count() - 1), ..top });
        (self.colors, self.coloring) = (None, None);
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
            .font_weight(gpui::FontWeight::NORMAL)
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
    let raw = &file.text()[bytes.clone()];
    let shown = file.line(number);
    let at = |byte: usize| shown_at(raw, byte.clamp(bytes.start, bytes.end) - bytes.start);
    let syntax: Vec<_> = viewer.rows.colors.as_ref().map_or_else(Vec::new, |colors| {
        let theme = gpui_component::Theme::global(cx).highlight_theme.clone();
        let styles = colors.styles(&bytes, &*theme);
        styles.into_iter().map(|(range, style)| (at(range.start)..at(range.end), style)).collect()
    });
    let (found, active): (Vec<(std::ops::Range<usize>, HighlightStyle)>, _) = match &viewer.find {
        Some(find) => {
            let (ranges, active) = find.finding.in_line(file, number);
            let stepped = active.and_then(|at| ranges.get(at).cloned());
            let styles = ranges.into_iter().enumerate();
            (styles.map(|(at, range)| (range, marked(active == Some(at), cx))).collect(), stepped)
        }
        None => (Vec::new(), None),
    };
    // GPUI merges overlapping styles in no set order, so the match stepped to takes its ink over the code's colors here.
    let ink = marked(true, cx).color;
    let highlights: Vec<_> = combine_highlights(syntax, found)
        .filter(|(range, _)| !range.is_empty())
        .map(|(range, mut style)| {
            if active.as_ref().is_some_and(|active| active.contains(&range.start)) {
                style.color = ink;
            }
            (range, style)
        })
        .collect();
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
