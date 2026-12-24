//! A diff's files and the chosen file's change, in one column or side by side, as the changes pane and a pull request's
//! pane both draw one. What it shows, which file is chosen, the lines marked and what its keys do are the client
//! library's [`DiffState`], which the pane holds and hands to each call; this lays it out in rows of the terminal and
//! scrolls them. Each line goes through [`printable`] as it is laid out. Only rows in view need widgets, along with
//! those kept for a drag selection.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::fit::{broken, columns, cut_end, cut_start, one_line, printable, wrapped};
use crate::frame::Room;
use crate::highlight;
use crate::keys::press;
use crate::keys_line::KeysLine;
use crate::theme;
use crate::window::Window;
use lithium_client::comments::Comment;
use lithium_client::data::{Contents, FileDiff};
use lithium_client::diff::{
    self, DiffState, HunkLine, Kind, Marked, Moved, Number, SIDE_BY_SIDE_LEAST, Scrolled, Tone as Said,
};
use lithium_client::keys::Hint;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use opentui::syntax::SyntaxTheme;
use opentui::widget::DiffColors;
use std::ops::{Range, RangeInclusive};
use std::sync::Arc;

/// It fills a pane of `room` under the pane's bar of one row and above the keys line `named`, whose rows it leaves.
pub struct DiffView {
    pub view: View,
    notes: Text,
    files: View,
    rule: Text,
    rows: View,
    selection: crate::selecting::Rows<usize>,
    /// Rows with widgets. A drag can take this beyond the rows in sight in either direction.
    mounted: Range<usize>,
    named: KeysLine,
    /// Each row of the change drawn is marked by the place of the line it shows, so that a click marks that line.
    change: Window<usize>,
    listed: Window<usize>,
    laid: Option<FileLayout>,
    room: Room,
    /// Rows its pane keeps below the change.
    below: usize,
    /// The change's rows drawn last.
    shown: Range<usize>,
}

struct Parts {
    listed: usize,
    rule: bool,
    change: usize,
}

struct FileLayout {
    file: usize,
    width: u16,
    side_by_side: bool,
    /// What its code was colored in, and each of its lines' colors, which a new width or way lays out again as they
    /// are.
    syntax: Arc<SyntaxTheme>,
    colored: Vec<LineColors>,
    digits: usize,
    rows: Vec<Row>,
    comments: Vec<Comment>,
}

enum Row {
    Whole(String, Tone),
    /// Numbers only on a line's first piece; the line's place on every piece.
    Line {
        old: Option<Number>,
        new: Option<Number>,
        kind: Kind,
        text: Vec<Span<'static>>,
        line: Option<usize>,
    },
    Pair(Option<Half>, Option<Half>),
}

impl Row {
    fn lines(&self) -> impl Iterator<Item = usize> {
        let (one, other) = match self {
            Row::Whole(..) => (None, None),
            Row::Line { line, .. } => (*line, None),
            Row::Pair(left, right) => {
                (left.as_ref().and_then(|half| half.line), right.as_ref().and_then(|half| half.line))
            }
        };
        one.into_iter().chain(other)
    }
}

struct Half {
    number: Option<Number>,
    kind: Kind,
    text: Vec<Span<'static>>,
    line: Option<usize>,
}

#[derive(Clone, Copy)]
enum Tone {
    Hunk,
    Said,
    /// A comment, indented by this many columns to stand under the lines' text.
    Comment(usize),
}

impl DiffView {
    pub fn new(app: &App, room: &Room, named: &KeysLine, clicks: &Clicks) -> Self {
        let notes = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let files = View::new(app).column().overflow(Overflow::Hidden);
        let rule = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().shrink(0.0);
        let viewport = View::new(app).column().grow(1.0).overflow(Overflow::Hidden).child(&rows);
        let view = View::new(app).column().grow(1.0).child(&notes).child(&files).child(&rule).child(&viewport);
        let (change, listed) = (Window::over(clicks, &view), Window::over(clicks, &files));
        Self {
            view,
            notes,
            files,
            rule,
            rows,
            selection: clicks.selecting.rows(&viewport, 0),
            mounted: 0..0,
            named: named.clone(),
            change,
            listed,
            laid: None,
            room: room.clone(),
            below: 0,
            shown: 0..0,
        }
    }

    /// Which file was chosen, and where it was scrolled to.
    pub fn forget(&mut self, diff: &mut DiffState) {
        diff.forget();
        self.change.to_first();
        self.listed.to_first();
    }

    /// What it has laid out is laid out again as it next draws, as the diff it was laid out from may have changed.
    pub fn laid_again(&mut self) {
        self.laid = None;
    }

    pub fn leave_below(&mut self, rows: usize) {
        self.below = rows;
    }

    pub fn unanswered(app: &App, diff: &mut DiffState, why: &str) {
        diff.unanswered(&one_line(app, why));
    }

    fn wide(&self) -> bool {
        self.room.width() >= SIDE_BY_SIDE_LEAST
    }

    /// How many lines a page of marking moves, and the line at the top of the change as it shows, at which marking
    /// begins.
    pub fn marking_room(&mut self, app: &App, diff: &DiffState) -> (usize, Option<usize>) {
        let top = match diff.marking() {
            true => None,
            false => {
                self.chosen_rows(app, diff);
                let rows = self.laid.as_ref().and_then(|laid| laid.rows.get(self.shown.clone()));
                rows.and_then(|rows| rows.iter().find_map(|row| row.lines().next()))
            }
        };
        (self.shown.len(), top)
    }

    pub fn key(&mut self, app: &App, diff: &mut DiffState, key: &KeyEvent) -> bool {
        match diff.key(&press(key), self.wide()) {
            Moved::Not => false,
            Moved::Took => true,
            Moved::Scroll(scrolled) => {
                self.scroll(app, diff, scrolled);
                true
            }
        }
    }

    pub fn scroll(&mut self, app: &App, diff: &DiffState, scrolled: Scrolled) {
        let page = isize::try_from(self.parts(app, diff).change).unwrap_or(1).max(1);
        let by = match scrolled {
            Scrolled::ToFirst => return self.change.to_first(),
            Scrolled::Afresh => {
                self.change.to_first();
                return self.listed.to_first();
            }
            Scrolled::Up => -1,
            Scrolled::Down => 1,
            Scrolled::PageUp => -page,
            Scrolled::PageDown => page,
            Scrolled::Home => isize::MIN,
            Scrolled::End => isize::MAX,
        };
        self.change.scroll(by);
    }

    /// A line clicked is marked, as C marks the line at the top, or, while lines are marked, the marking reaches it.
    pub fn point(&mut self, diff: &mut DiffState, row: RowClick) -> Option<PointerAction> {
        if self.change.pointed(row).is_some_and(|line| diff.point_line(line)) {
            return Some(PointerAction::Marked);
        }
        let chosen = self.listed.pointed(row)?;
        diff.point_file(chosen);
        self.change.to_first();
        Some(PointerAction::Marked)
    }

    /// The keys line, naming the keys `keys` gives from the view's own, as it shows `wide` or not and `scrolls` where
    /// the change runs past its rows. Its keys name scrolling only where the change scrolls in the rows the keys leave
    /// it, so they are named again if their rows changed.
    pub fn keys_line(
        &mut self,
        app: &App,
        diff: &DiffState,
        keys: impl Fn(bool, bool) -> Vec<Hint>,
    ) -> Vec<Span<'static>> {
        let (width, rows) = (usize::from(self.room.width()), self.keys_rows());
        let named = keys(self.wide(), self.scrolls(app, diff));
        let line = self.named.row(app, named, width);
        if self.keys_rows() == rows {
            return line;
        }
        let named = keys(self.wide(), self.scrolls(app, diff));
        self.named.row(app, named, width)
    }

    fn scrolls(&mut self, app: &App, diff: &DiffState) -> bool {
        let parts = self.parts(app, diff);
        parts.change > 0 && self.chosen_rows(app, diff) > parts.change
    }

    fn parts(&self, app: &App, diff: &DiffState) -> Parts {
        let (width, height) = self.room.size();
        let notes = self.notes(app, diff, width).len();
        let files = diff.files_read();
        let rest = usize::from(height).saturating_sub(1 + self.keys_rows() + notes + self.below);
        if files == 0 {
            return Parts { listed: 0, rule: false, change: rest };
        }
        let listed = files.min((rest.saturating_sub(1) / 3).max(1)).min(rest);
        match rest - listed {
            left if left >= 2 => Parts { listed, rule: true, change: left - 1 },
            _ => Parts { listed: files.min(rest), rule: false, change: 0 },
        }
    }

    /// Notes that say the changes shown are not all of them never give way: on a short page each keeps one line, cut to
    /// fit, and the change gives way instead.
    fn notes(&self, app: &App, diff: &DiffState, width: u16) -> Vec<String> {
        let partial = diff.partial();
        let narrow = diff.narrow(width >= SIDE_BY_SIDE_LEAST);
        let room = usize::from(width).saturating_sub(2);
        let lines: Vec<String> = partial.iter().chain(&narrow).flat_map(|note| wrapped(app, note, room)).collect();
        // No more than leaves the change some rows.
        let most = usize::from(self.room.height()).saturating_sub(6) / 2;
        if lines.len() <= most {
            return lines;
        }
        let fits = usize::from(self.room.height()).saturating_sub(1 + self.keys_rows());
        partial.iter().take(fits).map(|note| cut_end(app, note, room)).collect()
    }

    /// One before they are first drawn.
    fn keys_rows(&self) -> usize {
        self.named.rows().max(1)
    }

    pub fn draw(&mut self, app: &App, diff: &DiffState) {
        let theme = app.theme();
        self.notes.fg(theme.warning);
        self.rule.fg(theme.border);
        let width = self.room.width();
        let inside = usize::from(width).saturating_sub(2);
        let notes = self.notes(app, diff, width);
        self.notes
            .set_text(notes.join("\n"))
            .height(u16::try_from(notes.len()).unwrap_or(0))
            .visible(!notes.is_empty());
        let parts = self.parts(app, diff);
        self.files.clear();
        if let Some((said, tone)) = diff.instead() {
            self.clear_rows();
            let color = match tone {
                Said::Quiet => theme.muted,
                Said::Fault => theme.error,
            };
            self.rule.visible(false);
            self.files.height(0);
            for line in wrapped(app, &said, inside).into_iter().take(parts.change) {
                self.rows.add(&Text::new(app, line).fg(color).padding_x(1).wrap(WrapMode::None));
            }
            return;
        }
        self.draw_files(app, diff, parts.listed);
        self.rule.visible(parts.rule).set_text("─".repeat(usize::from(width)));
        self.draw_change(app, diff, parts.change);
    }

    fn draw_files(&mut self, app: &App, diff: &DiffState, room: usize) {
        let theme = app.theme();
        let files = diff.files();
        let inside = usize::from(self.room.width()).saturating_sub(2);
        let shown = self.listed.show_with(files.len(), room, diff.chosen());
        self.files.height(u16::try_from(room).unwrap_or(u16::MAX));
        for (number, file) in files.iter().enumerate().skip(shown.start).take(shown.len()) {
            let chosen = number == diff.chosen();
            let row = View::new(app).row().padding_x(1).overflow(Overflow::Hidden).height(1);
            self.listed.row(&row, number);
            if chosen {
                row.bg(theme.surface);
            }
            let counted = diff::counts(file);
            // The mark, the letter and the gap after it, and a gap before the counts.
            let room = inside.saturating_sub(4 + columns(app, &counted) + usize::from(!counted.is_empty()));
            let path = cut_start(app, &diff::path_shown(file), room);
            let mark = Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None);
            let (letter, color) = letter(file, &theme, &crate::theme::diff(&theme));
            row.add(&mark);
            row.add(&Text::new(app, format!("{letter} ")).fg(color).shrink(0.0).wrap(WrapMode::None));
            row.add(&Text::new(app, path).grow(1.0).wrap(WrapMode::None));
            if !counted.is_empty() {
                row.add(&Text::new(app, format!(" {counted}")).fg(theme.muted).shrink(0.0).wrap(WrapMode::None));
            }
            self.files.add(&row);
        }
    }

    /// Lays the change out first if it has not been for this width and way, and these comments.
    fn chosen_rows(&mut self, app: &App, diff: &DiffState) -> usize {
        let Some(file) = diff.chosen_file() else { return 0 };
        let chosen = diff.chosen();
        let width = self.room.width();
        let side_by_side = diff.shows_side_by_side(width >= SIDE_BY_SIDE_LEAST);
        let comments = diff.chosen_comments();
        let syntax = theme::syntax();
        let colored = |laid: &FileLayout| laid.file == chosen && Arc::ptr_eq(&laid.syntax, &syntax);
        let laid = self.laid.take();
        let fresh = laid.as_ref().is_some_and(|laid| {
            colored(laid) && (laid.width, laid.side_by_side, &laid.comments) == (width, side_by_side, &comments)
        });
        if !fresh {
            self.clear_rows();
        }
        self.laid = match laid {
            Some(laid) if fresh => Some(laid),
            laid => {
                let colored = laid.filter(colored).map(|laid| laid.colored);
                Some(lay_out(app, file, chosen, (width, side_by_side), (syntax, colored), comments))
            }
        };
        self.laid.as_ref().map_or(0, |laid| laid.rows.len())
    }

    fn clear_rows(&mut self) {
        self.rows.clear().translate(0.0, 0.0);
        self.change.afresh();
        self.mounted = 0..0;
    }

    fn draw_change(&mut self, app: &App, diff: &DiffState, room: usize) {
        if self.chosen_rows(app, diff) == 0 {
            self.clear_rows();
            return;
        }
        let laid = self.laid.as_ref().expect("laid out above");
        let marked = diff.marked();
        let at = diff.marked_at();
        let showing = |row: &Row| at.is_some_and(|at| row.lines().any(|line| line == at));
        let first = laid.rows.iter().position(showing);
        let last = laid.rows.iter().rposition(showing);
        let mark = at.zip(first.zip(last)).map(|(at, (first, last))| (at, first..last + 1));
        self.shown = self.change.range(laid.rows.len(), room, mark);
        if self.selection.show(app, self.shown.start).is_none() || self.mounted.is_empty() {
            self.clear_rows();
            self.mounted = self.shown.start..self.shown.start;
        }
        let laid = self.laid.as_ref().expect("laid out above");
        let drawn = |index| self.drawn(app, laid, &laid.rows[index], marked.as_ref(), diff.marks());
        for index in (self.shown.start..self.mounted.start).rev() {
            self.rows.insert(0, &drawn(index));
        }
        for index in self.mounted.end..self.shown.end {
            self.rows.add(&drawn(index));
        }
        self.mounted.start = self.mounted.start.min(self.shown.start);
        self.mounted.end = self.mounted.end.max(self.shown.end);
        self.rows.translate(0.0, -((self.shown.start - self.mounted.start) as f64));
    }

    fn drawn(
        &self,
        app: &App,
        laid: &FileLayout,
        row: &Row,
        marked: Option<&RangeInclusive<usize>>,
        marks: bool,
    ) -> View {
        let theme = app.theme();
        let colors = &crate::theme::diff(&theme);
        let theme = &theme;
        let line = View::new(app).row().padding_x(1).overflow(Overflow::Hidden).height(1);
        match row {
            Row::Whole(text, tone) => {
                let (color, indent) = match tone {
                    Tone::Hunk => (theme.accent, 0),
                    Tone::Said => (theme.muted, 0),
                    Tone::Comment(indent) => (theme.accent, *indent),
                };
                line.add(&Text::new(app, format!("{}{text}", " ".repeat(indent))).fg(color).wrap(WrapMode::None));
            }
            Row::Line { old, new, kind, text, line: at } => {
                line.bg(background(*kind, colors));
                let number = |number: &Option<Number>| match number {
                    Some(number) => format!("{number:>digits$}", digits = laid.digits),
                    None => " ".repeat(laid.digits),
                };
                let gutter = format!("{} {} ", number(old), number(new));
                let spans: Vec<Span<'static>> = vec![
                    gutter_span(gutter, is_marked(*at, marked), theme, colors),
                    sign(*kind, old.is_some() || new.is_some(), colors),
                ]
                .into_iter()
                .chain(text_spans(text, *kind, theme))
                .collect();
                line.add(&Text::new(app, spans).wrap(WrapMode::None));
                if let Some(at) = at.filter(|_| marks) {
                    self.change.row(&line, at);
                }
            }
            Row::Pair(left, right) => {
                let (left_width, right_width) = halves(self.room.width());
                line.add(&self.pane(app, laid, left.as_ref(), left_width, marked, marks));
                line.add(&Text::new(app, " │ ").fg(theme.border).shrink(0.0).wrap(WrapMode::None));
                line.add(&self.pane(app, laid, right.as_ref(), right_width, marked, marks));
            }
        }
        line
    }

    fn pane(
        &self,
        app: &App,
        laid: &FileLayout,
        half: Option<&Half>,
        width: usize,
        marked: Option<&RangeInclusive<usize>>,
        marks: bool,
    ) -> View {
        let theme = app.theme();
        let colors = &crate::theme::diff(&theme);
        let pane = View::new(app).row().width(u16::try_from(width).unwrap_or(u16::MAX)).overflow(Overflow::Hidden);
        if let Some(Half { number, kind, text, line }) = half {
            pane.bg(background(*kind, colors));
            let shown = match number {
                Some(number) => format!("{number:>digits$} ", digits = laid.digits),
                None => " ".repeat(laid.digits + 1),
            };
            let spans: Vec<Span<'static>> = vec![
                gutter_span(shown, is_marked(*line, marked), &theme, colors),
                sign(*kind, number.is_some(), colors),
            ]
            .into_iter()
            .chain(text_spans(text, *kind, &theme))
            .collect();
            pane.add(&Text::new(app, spans).wrap(WrapMode::None));
            if let Some(line) = line.filter(|_| marks) {
                self.change.row(&pane, line);
            }
        }
        pane
    }
}

/// The 5 is the two margins and the three columns that part the sides.
fn halves(width: u16) -> (usize, usize) {
    let inside = usize::from(width).saturating_sub(5);
    (inside / 2, inside - inside / 2)
}

fn letter(file: &FileDiff, theme: &Theme, colors: &DiffColors) -> (&'static str, Color) {
    let (letter, marked) = diff::letter(file.change);
    let color = match marked {
        Marked::Added => colors.added_sign,
        Marked::Removed => colors.removed_sign,
        Marked::Changed => theme.warning,
        Marked::Moved => theme.accent,
        Marked::Conflict => theme.error,
    };
    (letter, color)
}

fn is_marked(line: Option<usize>, marked: Option<&RangeInclusive<usize>>) -> bool {
    line.zip(marked).is_some_and(|(line, marked)| marked.contains(&line))
}

/// A line marked for a comment shows its numbers the other way round.
fn gutter_span(gutter: String, marked: bool, theme: &Theme, colors: &DiffColors) -> Span<'static> {
    match marked {
        true => gutter.fg(crate::theme::painted(theme).background).bg(theme.accent),
        false => gutter.fg(colors.line_number),
    }
}

fn background(kind: Kind, colors: &DiffColors) -> Color {
    match kind {
        Kind::Added => colors.added_bg,
        Kind::Removed => colors.removed_bg,
        Kind::Context | Kind::Note => colors.context_bg,
    }
}

fn sign(kind: Kind, first: bool, colors: &DiffColors) -> Span<'static> {
    match (kind, first) {
        (Kind::Added, true) => "+ ".fg(colors.added_sign),
        (Kind::Removed, true) => "- ".fg(colors.removed_sign),
        _ => "  ".into(),
    }
}

fn text_spans(text: &[Span<'static>], kind: Kind, theme: &Theme) -> Vec<Span<'static>> {
    match kind {
        Kind::Note => text.iter().map(|span| span.clone().fg(theme.muted)).collect(),
        _ => text.to_vec(),
    }
}

/// The client library's rows of the change, each broken into the rows of the terminal it takes at `width`.
fn lay_out(
    app: &App,
    file: &FileDiff,
    number: usize,
    (width, side_by_side): (u16, bool),
    (syntax, colored): (Arc<SyntaxTheme>, Option<Vec<LineColors>>),
    comments: Vec<Comment>,
) -> FileLayout {
    let inside = usize::from(width).saturating_sub(2);
    let laid_out = diff::lay_out(file, side_by_side, &comments);
    let digits = laid_out.digits;
    let colored = match &file.contents {
        Contents::Hunks(hunks) if diff::said(file).is_none() => {
            colored.unwrap_or_else(|| color(&diff::hunked(hunks), &file.path))
        }
        _ => Vec::new(),
    };
    let none = LineColors::default();
    let colors = |at: usize| colored.get(at).unwrap_or(&none);
    let (left, right) = halves(width);
    // Where a comment's lines' text begins: the number, a space, the sign, and a space, for each side shown.
    let indent = if side_by_side { digits + 3 } else { 2 * digits + 4 };
    let mut rows = Vec::new();
    for row in laid_out.rows {
        match row {
            diff::Row::Said(said) => {
                rows.extend(wrapped(app, &said, inside).into_iter().map(|line| Row::Whole(line, Tone::Said)));
            }
            diff::Row::Hunk(text) => {
                rows.extend(
                    broken(app, &printable(&text), inside).into_iter().map(|piece| Row::Whole(piece, Tone::Hunk)),
                );
            }
            diff::Row::Line { old, new, kind, text, at, line } => {
                let room = inside.saturating_sub(2 * digits + 4);
                let shown = colors(at).side(kind == Kind::Removed);
                for (piece, text) in pieces(app, &text, shown, room).into_iter().enumerate() {
                    let (old, new) = if piece == 0 { (old, new) } else { (None, None) };
                    rows.push(Row::Line { old, new, kind, text, line });
                }
            }
            diff::Row::Pair(one, other) => {
                let text = |side: usize| side.saturating_sub(digits + 3);
                let halves = |half: Option<diff::Half>, old: bool, room: usize| -> Vec<Half> {
                    let Some(diff::Half { number, kind, text, at, line }) = half else { return Vec::new() };
                    let pieces = pieces(app, &text, colors(at).side(old), room).into_iter().enumerate();
                    pieces
                        .map(|(piece, text)| Half { number: number.filter(|_| piece == 0), kind, text, line })
                        .collect()
                };
                let (mut one, mut other) =
                    (halves(one, true, text(left)).into_iter(), halves(other, false, text(right)).into_iter());
                loop {
                    match (one.next(), other.next()) {
                        (None, None) => break,
                        (one, other) => rows.push(Row::Pair(one, other)),
                    }
                }
            }
            diff::Row::Comment(comment) => {
                let said = wrapped(app, &diff::comment_said(&comment), inside.saturating_sub(indent + 2));
                rows.extend(said.into_iter().enumerate().map(|(at, piece)| {
                    let bar = if at == 0 { "┃" } else { " " };
                    Row::Whole(format!("{bar} {piece}"), Tone::Comment(indent))
                }));
            }
        }
    }
    FileLayout { file: number, width, side_by_side, syntax, colored, digits, rows, comments }
}

/// A line's colors on the side before the change and the side after, each empty where the line is not on that side.
#[derive(Default)]
struct LineColors {
    old: Vec<Span<'static>>,
    new: Vec<Span<'static>>,
}

impl LineColors {
    fn side(&self, old: bool) -> &[Span<'static>] {
        if old { &self.old } else { &self.new }
    }
}

/// Each side's lines are read as one text, as the client library's [`diff::side`] gives them.
fn color(hunked: &[HunkLine], path: &str) -> Vec<LineColors> {
    let mut colored: Vec<LineColors> = hunked.iter().map(|_| LineColors::default()).collect();
    for old in [true, false] {
        let (at, lines): (Vec<usize>, Vec<String>) =
            diff::side(hunked, old).map(|(at, text)| (at, printable(text))).unzip();
        for (at, spans) in at.into_iter().zip(highlight::lines(&lines.join("\n"), path)) {
            *if old { &mut colored[at].old } else { &mut colored[at].new } = spans;
        }
    }
    colored
}

/// A line broken to fit `room`, each piece in the colors of its part of the line, or plain where the line has none.
fn pieces(app: &App, text: &str, colored: &[Span<'static>], room: usize) -> Vec<Vec<Span<'static>>> {
    let shown = printable(text);
    let broken = broken(app, &shown, room);
    if colored.is_empty() {
        return broken.into_iter().map(|piece| vec![Span::raw(piece)]).collect();
    }
    let mut colored = colored.iter().cloned();
    let mut left: Option<Span<'static>> = None;
    broken
        .into_iter()
        .map(|piece| {
            let mut spans = Vec::new();
            let mut room = piece.len();
            while room > 0 {
                let Some(span) = left.take().or_else(|| colored.next()) else { break };
                let (now, rest) = span.content.split_at(span.content.len().min(room));
                if !rest.is_empty() {
                    left = Some(Span::styled(rest.to_owned(), span.style));
                }
                room -= now.len();
                spans.push(Span::styled(now.to_owned(), span.style));
            }
            spans
        })
        .collect()
}
