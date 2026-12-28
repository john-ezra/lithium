//! The chosen file's change, a row of the list for each of the client library's rows: a hunk's header in a quiet
//! band, what is said of a file whose lines do not show, a line in one column or a pair side by side, and a comment in
//! a block under its lines. A line added or removed is tinted from edge to edge of the room it has, behind its sign,
//! and what changed within a line rewritten in place is tinted a step stronger. A long line wraps within its row, as
//! the terminal goes on in the rows after it. Code is colored by the kit's tree-sitter grammars in Lithium's code
//! colors, as a reply's code is, each side of the change read as one text so that a line inside a comment or a string
//! that began lines before is colored as one.

use crate::look::{HAIRLINE, LINE, Look, MARGIN, SMALL_CODE, SMALL_LINE, STROKE, TEXT, UNIT, round};
use crate::parts::{self, Icon, Lit};
use crate::selecting::Selecting;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, HighlightStyle, Hsla, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, StyledText, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::Rope;
use gpui_component::highlighter::{HighlightTheme, SyntaxHighlighter};
use lithium_client::comments::{Comment, Side};
use lithium_client::data::{Contents, FileDiff};
use lithium_client::diff::{self, Half, Kind, Number, Row};
use lithium_client::viewer::shown;
use std::ops::{Range, RangeInclusive};
use std::sync::Arc;

/// What a click on a line does.
pub type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Syntax coloring work dispatched to a background thread.
pub(super) struct ColorJob {
    pub hunks: Arc<str>,
    pub path: String,
    pub code: Arc<HighlightTheme>,
}

/// The chosen file's change as laid out, kept until the file, the way it shows, its comments or the code colors
/// change.
pub struct Laid {
    pub file: usize,
    pub path: String,
    pub side_by_side: bool,
    pub comments: Vec<Comment>,
    code: Arc<HighlightTheme>,
    said: Option<String>,
    digits: usize,
    pub rows: Vec<Row>,
    /// Each of the hunk's lines' colors, by its place among them, filled once background highlighting finishes.
    colors: Vec<LineColors>,
    /// What changed within each of the hunk's lines that was rewritten in place, as the bytes of the line as it shows.
    within: Vec<Option<Range<usize>>>,
    /// The bytes of the hunks each of their lines' text is at, by its place among them.
    bytes: Vec<Range<usize>>,
    pub selecting: Selecting,
}

/// The text of a file's change, which its lines are selected in.
fn hunks(file: &FileDiff) -> &str {
    match &file.contents {
        Contents::Hunks(hunks) => hunks,
        _ => "",
    }
}

/// The selection of the text of a file's change, which copies its lines' own.
pub fn selecting<V: 'static>(file: &FileDiff, cx: &mut Context<V>) -> Selecting {
    Selecting::new(hunks(file).into(), |hunks, chosen| diff::selected(hunks, chosen.side, &chosen.bytes), cx)
}

pub(super) fn color_job(file: &FileDiff, code: Arc<HighlightTheme>) -> Option<ColorJob> {
    match &file.contents {
        Contents::Hunks(hunks) if !hunks.is_empty() && diff::said(file).is_none() => {
            Some(ColorJob { hunks: Arc::from(hunks.as_str()), path: file.path.clone(), code })
        }
        _ => None,
    }
}

pub(super) fn color_hunks(job: &ColorJob) -> Vec<LineColors> {
    let hunked: Vec<_> = diff::lines(&job.hunks).map(|(_, line)| line).collect();
    color(&hunked, &job.path, &job.code)
}

#[derive(Default)]
pub(super) struct LineColors {
    old: Vec<(Range<usize>, HighlightStyle)>,
    new: Vec<(Range<usize>, HighlightStyle)>,
}

impl Laid {
    /// Builds layout, byte ranges, and within-line diffs synchronously while deferring tree-sitter syntax highlighting
    /// to a background [`ColorJob`].
    pub(super) fn uncolored(
        file: &FileDiff,
        number: usize,
        side_by_side: bool,
        comments: Vec<Comment>,
        selecting: Selecting,
        code: Arc<HighlightTheme>,
    ) -> (Self, Option<ColorJob>) {
        let said = diff::said(file);
        let laid_out = diff::lay_out(file, side_by_side, &comments);
        let (bytes, within, job) = match &file.contents {
            Contents::Hunks(hunks) if said.is_none() => {
                let (bytes, hunked): (Vec<_>, Vec<_>) = diff::lines(hunks).unzip();
                let job =
                    Some(ColorJob { hunks: Arc::from(hunks.as_str()), path: file.path.clone(), code: code.clone() });
                (bytes, within(&hunked), job)
            }
            _ => (Vec::new(), Vec::new(), None),
        };
        let laid = Self {
            file: number,
            path: file.path.clone(),
            side_by_side,
            comments,
            code,
            said,
            digits: laid_out.digits,
            rows: laid_out.rows,
            colors: Vec::new(),
            within,
            bytes,
            selecting,
        };
        (laid, job)
    }

    /// Recomputes only the cheap row layout when comments or side-by-side mode changed for the exact same file hunks,
    /// preserving syntax colors, within-line diffs, and byte ranges.
    pub(super) fn relayout(&mut self, file: &FileDiff, number: usize, side_by_side: bool, comments: Vec<Comment>) {
        let laid_out = diff::lay_out(file, side_by_side, &comments);
        self.file = number;
        self.side_by_side = side_by_side;
        self.comments = comments;
        self.digits = laid_out.digits;
        self.rows = laid_out.rows;
    }

    pub(super) fn set_colors(&mut self, colors: Vec<LineColors>) {
        self.colors = colors;
    }

    pub(super) fn reset_code(&mut self, code: Arc<HighlightTheme>) {
        self.code = code;
        self.colors.clear();
    }

    pub(super) fn has_code(&self, code: &Arc<HighlightTheme>) -> bool {
        Arc::ptr_eq(&self.code, code)
    }

    /// Whether it still shows the file as it is to show now.
    pub fn fresh(&self, file: usize, side_by_side: bool, comments: &[Comment], code: &Arc<HighlightTheme>) -> bool {
        (self.file, self.side_by_side, self.comments.as_slice()) == (file, side_by_side, comments)
            && Arc::ptr_eq(&self.code, code)
    }

    /// Whether the file's path, hunks, and non-hunk notice are byte-for-byte identical to what this layout holds.
    pub fn same_contents(&self, file: &FileDiff) -> bool {
        self.path == file.path && self.said == diff::said(file) && self.selecting.is_of(hunks(file))
    }

    /// Whether what is selected in it is still what `file` shows: the same file shown the same way, its hunks byte for
    /// byte as they were.
    pub fn selects_in(&self, file: &FileDiff, side_by_side: bool) -> bool {
        (self.path.as_str(), self.side_by_side) == (file.path.as_str(), side_by_side)
            && self.selecting.is_of(hunks(file))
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

    /// The row at `at`, its lines in `marked` set apart. `click` makes what a click on a line does.
    pub fn draw(
        &self,
        at: usize,
        marked: Option<&RangeInclusive<usize>>,
        click: &dyn Fn(usize) -> OnClick,
        cx: &App,
    ) -> AnyElement {
        let Some(row) = self.rows.get(at) else { return div().into_any_element() };
        let look = Look::global(cx);
        let tones = look.tones;
        match row {
            // A band across, which stands a little off the lines of the hunk before it, and is as high as its words
            // take: a long line of code named after the numbers wraps, as it does in the hunk under it.
            Row::Hunk(text) => {
                let band = div()
                    .min_h(UNIT * 6.5)
                    .py(UNIT * 0.75)
                    .pl(MARGIN)
                    .pr(UNIT * 3.)
                    .flex()
                    .items_center()
                    .bg(tones.hover)
                    .border_b(HAIRLINE)
                    .border_color(tones.line)
                    .text_size(SMALL_CODE)
                    .line_height(SMALL_LINE)
                    .text_color(tones.note)
                    .child(div().min_w_0().child(SharedString::from(clean(text))));
                div().when(at > 0, |row| row.pt(UNIT)).pb(UNIT).child(band).into_any_element()
            }
            Row::Said(text) => parts::instead(clean(text), false, cx).into_any_element(),
            Row::Comment(comment) => {
                // The lines it is on are said quietly, before its words.
                let said = diff::comment_said(comment);
                let on = comment.lines().len() + 1;
                let quiet = HighlightStyle { color: Some(tones.note), ..HighlightStyle::default() };
                let said = StyledText::new(said).with_highlights([(0..on, quiet)]);
                let mark = div().flex_none().h(LINE).flex().items_center();
                let block = div()
                    .px(UNIT * 3.)
                    .py(UNIT * 2.)
                    .flex()
                    .items_start()
                    .gap(UNIT * 2.)
                    .rounded(round::BLOCK)
                    .border(HAIRLINE)
                    .border_color(tones.line)
                    .bg(tones.field)
                    .font_family(look.sans.clone())
                    .text_size(TEXT)
                    .text_color(tones.rest)
                    .child(mark.child(parts::small_icon(Icon::Comment, tones.note)))
                    .child(div().flex_1().min_w_0().child(said));
                div().px(MARGIN).py(UNIT * 1.5).child(block).into_any_element()
            }
            Row::Line { old, new, kind, text, at: line_at, line } => {
                let number = |number: &Option<Number>| match number {
                    Some(number) => format!("{number:>digits$}", digits = self.digits),
                    None => " ".repeat(self.digits),
                };
                let numbers = format!("{} {}", number(old), number(new));
                let first = old.is_some() || new.is_some();
                let marked = is_marked(*line, marked);
                let drawn = self.line(numbers, *kind, first, text, (*line_at, None), marked, cx);
                let drawn = ground(*kind, marked, drawn, cx);
                match line {
                    Some(line) => drawn.id(("line", at)).on_click(click(*line)).into_any_element(),
                    None => drawn.into_any_element(),
                }
            }
            Row::Pair(left, right) => div()
                .w_full()
                .flex()
                .child(self.half(left.as_ref(), Side::Old, marked, click, cx))
                .child(self.half(right.as_ref(), Side::New, marked, click, cx))
                .into_any_element(),
        }
    }

    /// One side of a pair: half the row whatever it holds, so that the line between the two sides runs down the
    /// middle, which is where a selection tells one side from the other.
    fn half(
        &self,
        half: Option<&Half>,
        of: Side,
        marked: Option<&RangeInclusive<usize>>,
        click: &dyn Fn(usize) -> OnClick,
        cx: &App,
    ) -> AnyElement {
        let side = div().flex_1().flex_basis(px(0.)).min_w_0();
        let side = match of {
            Side::Old => side,
            Side::New => side.border_l(HAIRLINE).border_color(Look::global(cx).tones.line),
        };
        let Some(Half { number, kind, text, at, line }) = half else { return side.into_any_element() };
        let numbers = match number {
            Some(number) => format!("{number:>digits$}", digits = self.digits),
            None => " ".repeat(self.digits),
        };
        let marked = is_marked(*line, marked);
        let drawn = self.line(numbers, *kind, number.is_some(), text, (*at, Some(of)), marked, cx);
        let side = side.child(ground(*kind, marked, drawn, cx).h_full());
        match line {
            Some(line) => {
                let named = if of == Side::Old { "old line" } else { "new line" };
                side.id((named, *at)).on_click(click(*line)).into_any_element()
            }
            None => side.into_any_element(),
        }
    }

    fn spans(&self, at: usize, old: bool) -> &[(Range<usize>, HighlightStyle)] {
        match self.colors.get(at) {
            Some(colors) if old => &colors.old,
            Some(colors) => &colors.new,
            None => &[],
        }
    }

    /// A line's numbers, its sign on its first row, and its text, which wraps under itself. `at` is its place among
    /// the hunk's lines, and the side it is drawn on where two show.
    #[expect(clippy::too_many_arguments, reason = "the parts of one line, each drawn as the terminal draws it")]
    fn line(
        &self,
        numbers: String,
        kind: Kind,
        first: bool,
        text: &str,
        (at, side): (usize, Option<Side>),
        marked: bool,
        cx: &App,
    ) -> Div {
        let look = Look::global(cx);
        let (colors, tones) = (look.colors, look.tones);
        let numbers = div()
            .flex_none()
            .pr(UNIT * 1.5)
            .whitespace_nowrap()
            .text_color(if marked { colors.foreground } else { tones.note })
            .child(numbers);
        let sign = div().flex_none().w(UNIT * 5.).text_center();
        let sign = match (kind, first) {
            (Kind::Added, true) => sign.text_color(colors.success).child("+"),
            (Kind::Removed, true) => sign.text_color(colors.error).child("−"),
            _ => sign,
        };
        let text = match kind {
            Kind::Note => div().text_color(tones.note).child(SharedString::from(clean(text))),
            _ => {
                let old = side.map_or(kind == Kind::Removed, |side| side == Side::Old);
                let spans = self.spans(at, old);
                let stronger = if kind == Kind::Removed { tones.removed_within } else { tones.added_within };
                let spans = match self.within.get(at) {
                    Some(Some(changed)) => under(spans, changed, stronger),
                    _ => spans.to_vec(),
                };
                let styled = StyledText::new(shown(text)).with_highlights(spans);
                let chosen = self.selecting.chosen(cx);
                div().child(self.selecting.line(self.bytes[at].clone(), side, styled, chosen.as_ref()))
            }
        };
        div().flex().text_color(tones.rest).child(numbers).child(sign).child(text.flex_1().min_w_0())
    }
}

/// A line's ground, from edge to edge of the room it has: its tint where it was added or removed, and, where it is
/// marked, the chosen row's tone over that with the accent down its left edge.
fn ground(kind: Kind, marked: bool, line: Div, cx: &App) -> Div {
    let look = Look::global(cx);
    let tones = look.tones;
    let tint = match kind {
        Kind::Added => Some(tones.added),
        Kind::Removed => Some(tones.removed),
        Kind::Context | Kind::Note => None,
    };
    let held = div().h_full().pl(MARGIN).pr(UNIT * 2.).child(line);
    let ground = div().relative().when_some(tint, |ground, tint| ground.bg(tint));
    if !marked {
        return ground.child(held);
    }
    let edge = div().absolute().top_0().bottom_0().left_0().w(STROKE).bg(look.colors.accent);
    ground.child(held.bg(tones.chosen)).child(edge)
}

/// A row of the files listed, lit where it is the one chosen: a drawing of its change in that change's color, the
/// letter Git lists the change by, its path cut from the start, and how many lines it adds and removes.
pub fn file_row(file: &FileDiff, chosen: bool, cx: &App) -> Div {
    let look = Look::global(cx);
    let colors = look.colors;
    let (letter, marked) = diff::letter(file.change);
    let (change, color) = match marked {
        diff::Marked::Added => (Icon::FileAdded, colors.success),
        diff::Marked::Removed => (Icon::FileRemoved, colors.error),
        diff::Marked::Changed => (Icon::FileChanged, colors.warning),
        diff::Marked::Moved => (Icon::FileMoved, colors.accent),
        diff::Marked::Conflict => (Icon::FileConflict, colors.error),
    };
    let counted = match file.lines {
        Some(lines) => Some(parts::counts(lines.added, lines.removed, cx)),
        // What the library says of a file with no lines to count, as that it is binary.
        None => Some(diff::counts(file))
            .filter(|said| !said.is_empty())
            .map(|said| parts::aside(said, cx).flex_none().font_family(look.sans.clone())),
    };
    let letter = div().flex_none().text_size(SMALL_CODE).text_color(look.tones.note).child(letter);
    parts::row(if chosen { Lit::Chosen } else { Lit::No }, cx)
        .w_full()
        .child(parts::small_icon(change, color))
        .child(letter)
        .child(div().flex_1().min_w_0().whitespace_nowrap().text_ellipsis_start().child(diff::path_shown(file)))
        .children(counted)
}

fn is_marked(line: Option<usize>, marked: Option<&RangeInclusive<usize>>) -> bool {
    line.zip(marked).is_some_and(|(line, marked)| marked.contains(&line))
}

/// What is said beside a change's lines as it shows: a tab as four spaces, and no other control character, which would
/// show as nothing or as a box.
fn clean(text: &str) -> String {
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

/// Each side's lines, as they show, read as one text in the language the path names, and its colors given back
/// to each line.
fn color(hunked: &[diff::HunkLine], path: &str, code: &HighlightTheme) -> Vec<LineColors> {
    let mut colored: Vec<LineColors> = hunked.iter().map(|_| LineColors::default()).collect();
    let language = language(path);
    for old in [true, false] {
        let (at, lines): (Vec<usize>, Vec<String>) =
            diff::side(hunked, old).map(|(at, text)| (at, shown(text))).unzip();
        if lines.is_empty() {
            continue;
        }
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

/// What changed within each line that was rewritten in place, by the line's place among the hunk's lines. Where as
/// many lines were added as were removed just before them, each is read against the one it takes the place of, and
/// what the two do not share at their ends is what changed. A line that shares no more with the other than its indent
/// has none: its tint already says the whole of it changed.
fn within(hunked: &[diff::HunkLine]) -> Vec<Option<Range<usize>>> {
    let mut changed = vec![None; hunked.len()];
    let line = |at: usize, of: Kind| match hunked.get(at) {
        Some(diff::HunkLine::Line(kind, text)) if *kind == of => Some(*text),
        _ => None,
    };
    let mut at = 0;
    while at < hunked.len() {
        let removed = (at..).take_while(|at| line(*at, Kind::Removed).is_some()).count();
        let added = (at + removed..).take_while(|at| line(*at, Kind::Added).is_some()).count();
        if removed == added {
            for (old, new) in (at..at + removed).zip(at + removed..) {
                let sides = line(old, Kind::Removed).zip(line(new, Kind::Added));
                let Some((before, after)) = sides.and_then(|(before, after)| differing(&shown(before), &shown(after)))
                else {
                    continue;
                };
                changed[old] = Some(before).filter(|changed| !changed.is_empty());
                changed[new] = Some(after).filter(|changed| !changed.is_empty());
            }
        }
        at += (removed + added).max(1);
    }
    changed
}

/// The bytes of each of two lines between what they share at their start and at their end, where they share more
/// than their indent.
fn differing(before: &str, after: &str) -> Option<(Range<usize>, Range<usize>)> {
    let shared = |one: &mut dyn Iterator<Item = char>, other: &mut dyn Iterator<Item = char>| -> usize {
        one.zip(other).take_while(|(one, other)| one == other).map(|(one, _)| one.len_utf8()).sum()
    };
    let start = shared(&mut before.chars(), &mut after.chars());
    let end = shared(&mut before[start..].chars().rev(), &mut after[start..].chars().rev());
    let more_than_indent = end > 0 || !before[..start].trim_start().is_empty();
    more_than_indent.then(|| (start..before.len() - end, start..after.len() - end))
}

/// A line's colors with `tone` under the part of it that `changed`.
fn under(
    spans: &[(Range<usize>, HighlightStyle)],
    changed: &Range<usize>,
    tone: Hsla,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut colored = Vec::with_capacity(spans.len() + 2);
    // Each stretch of the line in three pieces: before what changed, within it, and after it.
    let mut cover = |stretch: Range<usize>, style: HighlightStyle| {
        let within = stretch.start.max(changed.start)..stretch.end.min(changed.end);
        if stretch.start < changed.start.min(stretch.end) && style != HighlightStyle::default() {
            colored.push((stretch.start..changed.start.min(stretch.end), style));
        }
        if within.start < within.end {
            colored.push((within, HighlightStyle { background_color: Some(tone), ..style }));
        }
        if changed.end.max(stretch.start) < stretch.end && style != HighlightStyle::default() {
            colored.push((changed.end.max(stretch.start)..stretch.end, style));
        }
    };
    let mut at = 0;
    for (span, style) in spans {
        cover(at..span.start, HighlightStyle::default());
        cover(span.clone(), *style);
        at = span.end;
    }
    cover(at..changed.end.max(at), HighlightStyle::default());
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
