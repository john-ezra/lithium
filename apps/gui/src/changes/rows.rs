//! The chosen file's change, a row of the list for each of the client library's rows: a hunk's header, what is said of
//! a file whose lines do not show, a line in one column or a pair side by side, and a comment under its lines. A long
//! line wraps within its row, as the terminal goes on in the rows after it. Code is colored by the kit's tree-sitter
//! grammars in Lithium's code colors, as a reply's code is, each side of the change read as one text so that a line
//! inside a comment or a string that began lines before is colored as one.

use crate::look::{LINE, Look, UNIT, hsla};
use gpui::{
    AnyElement, App, Div, HighlightStyle, Hsla, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, SharedString, Styled, StyledText, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::highlighter::{HighlightTheme, SyntaxHighlighter};
use gpui_component::{ActiveTheme, Rope};
use lithium_client::comments::Comment;
use lithium_client::data::{Contents, FileDiff};
use lithium_client::diff::{self, Half, Kind, Number, Row};
use std::ops::{Range, RangeInclusive};
use std::sync::Arc;

/// How much of the success and error colors a line added or removed is filled with, as the terminal fills it.
const CHANGED: f32 = 0.2;

/// What a press on a line does.
pub type OnPress = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

/// The chosen file's change as laid out, kept until the file, the way it shows, its comments or the code colors
/// change.
pub struct Laid {
    pub file: usize,
    pub path: String,
    pub side_by_side: bool,
    pub comments: Vec<Comment>,
    code: Arc<HighlightTheme>,
    digits: usize,
    pub rows: Vec<Row>,
    /// Each of the hunk's lines' colors, by its place among them.
    colors: Vec<LineColors>,
}

#[derive(Default)]
struct LineColors {
    old: Vec<(Range<usize>, HighlightStyle)>,
    new: Vec<(Range<usize>, HighlightStyle)>,
}

impl Laid {
    pub fn of(file: &FileDiff, number: usize, side_by_side: bool, comments: Vec<Comment>, cx: &App) -> Self {
        let code = cx.theme().highlight_theme.clone();
        let laid_out = diff::lay_out(file, side_by_side, &comments);
        let colors = match &file.contents {
            Contents::Hunks(hunks) if diff::said(file).is_none() => color(&diff::hunked(hunks), &file.path, &code),
            _ => Vec::new(),
        };
        Self {
            file: number,
            path: file.path.clone(),
            side_by_side,
            comments,
            code,
            digits: laid_out.digits,
            rows: laid_out.rows,
            colors,
        }
    }

    /// Whether it still shows the file as it is to show now.
    pub fn fresh(&self, file: usize, side_by_side: bool, comments: &[Comment], cx: &App) -> bool {
        (self.file, self.side_by_side, self.comments.as_slice()) == (file, side_by_side, comments)
            && Arc::ptr_eq(&self.code, &cx.theme().highlight_theme)
    }

    /// The first line among the rows from `top` on that are in sight, as the terminal looks among those on screen.
    pub fn line_in_sight(&self, top: usize, in_sight: impl Fn(usize) -> bool) -> Option<usize> {
        let rows = self.rows.get(top..)?.iter().zip(top..);
        rows.take_while(|(_, at)| in_sight(*at)).find_map(|(row, _)| row.lines().next())
    }

    /// The row that shows the line.
    pub fn row_of(&self, line: usize) -> Option<usize> {
        self.rows.iter().position(|row| row.lines().any(|at| at == line))
    }

    /// The row at `at`, its lines in `marked` showing their numbers the other way round. `click` makes what a press on
    /// a line does.
    pub fn draw(
        &self,
        at: usize,
        marked: Option<&RangeInclusive<usize>>,
        click: &dyn Fn(usize) -> OnPress,
        cx: &App,
    ) -> AnyElement {
        let Some(row) = self.rows.get(at) else { return div().into_any_element() };
        let look = Look::global(cx);
        let colors = look.colors;
        let whole =
            |text: &str, color: Hsla| div().px(UNIT * 2.).text_color(color).child(SharedString::from(clean(text)));
        match row {
            Row::Hunk(text) => whole(text, colors.accent).into_any_element(),
            // Said as prose, in the face the app is read in.
            Row::Said(text) => whole(text, colors.muted).font_family(look.sans.clone()).into_any_element(),
            Row::Comment(comment) => {
                // The numbers, and the sign, of each side shown.
                let indent = if self.side_by_side { self.digits + 3 } else { 2 * self.digits + 4 };
                div()
                    .px(UNIT * 2.)
                    .flex()
                    .text_color(colors.accent)
                    .child(div().flex_none().whitespace_nowrap().child(" ".repeat(indent)))
                    .child(div().flex_none().child("┃ "))
                    .child(div().flex_1().min_w_0().child(SharedString::from(diff::comment_said(comment))))
                    .into_any_element()
            }
            Row::Line { old, new, kind, text, at: line_at, line } => {
                let number = |number: &Option<Number>| match number {
                    Some(number) => format!("{number:>digits$}", digits = self.digits),
                    None => " ".repeat(self.digits),
                };
                let gutter = format!("{} {} ", number(old), number(new));
                let first = old.is_some() || new.is_some();
                let spans = self.spans(*line_at, *kind == Kind::Removed);
                let drawn = self.line(gutter, *kind, first, text, spans, is_marked(*line, marked), cx);
                let drawn = div().px(UNIT * 2.).bg(background(*kind, cx)).child(drawn);
                match line {
                    Some(line) => {
                        drawn.id(("line", at)).on_mouse_down(MouseButton::Left, click(*line)).into_any_element()
                    }
                    None => drawn.into_any_element(),
                }
            }
            Row::Pair(left, right) => div()
                .w_full()
                .px(UNIT * 2.)
                .flex()
                .child(self.half(left.as_ref(), true, marked, click, cx))
                .child(div().flex_none().text_color(colors.border).whitespace_nowrap().child(" │ "))
                .child(self.half(right.as_ref(), false, marked, click, cx))
                .into_any_element(),
        }
    }

    fn half(
        &self,
        half: Option<&Half>,
        old: bool,
        marked: Option<&RangeInclusive<usize>>,
        click: &dyn Fn(usize) -> OnPress,
        cx: &App,
    ) -> Div {
        let side = div().flex_1().flex_basis(px(0.)).min_w_0();
        let Some(Half { number, kind, text, at, line }) = half else { return side };
        let gutter = match number {
            Some(number) => format!("{number:>digits$} ", digits = self.digits),
            None => " ".repeat(self.digits + 1),
        };
        let drawn =
            self.line(gutter, *kind, number.is_some(), text, self.spans(*at, old), is_marked(*line, marked), cx);
        let side = side.bg(background(*kind, cx)).child(drawn);
        match line {
            Some(line) => side.on_mouse_down(MouseButton::Left, click(*line)),
            None => side,
        }
    }

    fn spans(&self, at: usize, old: bool) -> &[(Range<usize>, HighlightStyle)] {
        match self.colors.get(at) {
            Some(colors) if old => &colors.old,
            Some(colors) => &colors.new,
            None => &[],
        }
    }

    /// A line's numbers, its sign on its first row, and its text, which wraps under itself.
    #[expect(clippy::too_many_arguments, reason = "the parts of one line, each drawn as the terminal draws it")]
    fn line(
        &self,
        gutter: String,
        kind: Kind,
        first: bool,
        text: &str,
        spans: &[(Range<usize>, HighlightStyle)],
        marked: bool,
        cx: &App,
    ) -> Div {
        let look = Look::global(cx);
        let colors = look.colors;
        let gutter = div().flex_none().whitespace_nowrap().child(gutter);
        let gutter = match marked {
            true => gutter.bg(colors.accent).text_color(colors.background),
            false => gutter.text_color(colors.muted),
        };
        let sign = match (kind, first) {
            (Kind::Added, true) => div().text_color(colors.success).child("+ "),
            (Kind::Removed, true) => div().text_color(colors.error).child("- "),
            _ => div().child("  "),
        };
        let shown = clean(text);
        let text = match kind {
            Kind::Note => div().text_color(colors.muted).child(SharedString::from(shown)),
            _ => {
                let spans = spans.iter().filter(|(range, _)| range.end <= shown.len()).cloned();
                div().child(StyledText::new(shown.clone()).with_highlights(spans.collect::<Vec<_>>()))
            }
        };
        div().flex().child(gutter).child(sign.flex_none().whitespace_nowrap()).child(text.flex_1().min_w_0())
    }
}

/// A row of the files listed: the mark on the one chosen, the letter of its change, its path cut from the start, and
/// how many lines it adds and removes.
pub fn file_row(file: &FileDiff, chosen: bool, cx: &App) -> Div {
    let colors = Look::global(cx).colors;
    let (letter, marked) = diff::letter(file.change);
    let letter_color = match marked {
        diff::Marked::Added => colors.success,
        diff::Marked::Removed => colors.error,
        diff::Marked::Changed => colors.warning,
        diff::Marked::Moved => colors.accent,
        diff::Marked::Conflict => colors.error,
    };
    let counted = diff::counts(file);
    div()
        .w_full()
        .h(LINE)
        .px(UNIT * 2.)
        .flex()
        .when(chosen, |row| row.bg(colors.surface))
        .child(div().flex_none().whitespace_nowrap().child(if chosen { "› " } else { "  " }))
        .child(div().flex_none().whitespace_nowrap().text_color(letter_color).child(format!("{letter} ")))
        .child(div().flex_1().min_w_0().whitespace_nowrap().text_ellipsis_start().child(diff::path_shown(file)))
        .when(!counted.is_empty(), |row| {
            row.child(div().flex_none().whitespace_nowrap().text_color(colors.muted).child(format!(" {counted}")))
        })
}

fn is_marked(line: Option<usize>, marked: Option<&RangeInclusive<usize>>) -> bool {
    line.zip(marked).is_some_and(|(line, marked)| marked.contains(&line))
}

fn background(kind: Kind, cx: &App) -> Hsla {
    let palette = Look::global(cx).palette;
    match kind {
        Kind::Added => hsla(palette.background.mixed(palette.success, CHANGED)),
        Kind::Removed => hsla(palette.background.mixed(palette.error, CHANGED)),
        Kind::Context | Kind::Note => gpui::transparent_black(),
    }
}

/// A line of a change as it shows: a tab as four spaces, and no other control character, which would show as nothing
/// or as a box.
pub fn clean(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\t' => shown.push_str("    "),
            character if character.is_control() => {}
            character => shown.push(character),
        }
    }
    shown
}

/// A path or a reason the daemon sent, as one line.
pub fn one_line(text: &str) -> String {
    clean(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Each side's lines, cleaned as they show, read as one text in the language the path names, and its colors given back
/// to each line.
fn color(hunked: &[diff::HunkLine], path: &str, code: &HighlightTheme) -> Vec<LineColors> {
    let mut colored: Vec<LineColors> = hunked.iter().map(|_| LineColors::default()).collect();
    let language = language(path);
    for old in [true, false] {
        let (at, lines): (Vec<usize>, Vec<String>) =
            diff::side(hunked, old).map(|(at, text)| (at, clean(text))).unzip();
        let text = lines.join("\n");
        let mut highlighter = SyntaxHighlighter::new(&language);
        highlighter.update(None, &Rope::from(text.as_str()), None);
        let styles = highlighter.styles(&(0..text.len()), code);
        let mut start = 0;
        let mut styles = styles.into_iter().peekable();
        for (at, line) in at.into_iter().zip(&lines) {
            let end = start + line.len();
            let mut spans = Vec::new();
            while let Some((range, style)) = styles.peek().cloned() {
                if range.start >= end {
                    break;
                }
                let (from, to) = (range.start.max(start), range.end.min(end));
                if from < to && style != HighlightStyle::default() {
                    spans.push((from - start..to - start, style));
                }
                if range.end > end {
                    break;
                }
                styles.next();
            }
            *if old { &mut colored[at].old } else { &mut colored[at].new } = spans;
            // The line break between lines.
            start = end + 1;
        }
    }
    colored
}

/// The kit's name for the language of a file, from its extension or else its name, with the few names its own table
/// lacks.
fn language(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let extension = name.rsplit_once('.').map_or(name.as_str(), |(_, extension)| extension);
    match extension {
        "h" => "c",
        "hpp" | "hh" | "cc" | "cxx" => "cpp",
        "jsx" | "mjs" | "cjs" => "javascript",
        "mts" | "cts" => "typescript",
        "zsh" => "bash",
        "htm" => "html",
        extension => extension,
    }
    .to_owned()
}
