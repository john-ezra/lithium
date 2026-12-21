//! A diff's files and the chosen file's change, in one column or side by side, as the changes pane and a pull request's
//! pane both show one. What the daemon sends is from outside, so it is cleaned once, where it enters the view: each path
//! and a reason as one line each as they are taken, and each line of a change through [`printable`] as it is laid out
//! in rows. Only the rows that fit are given widgets, so a change of thousands of lines costs what a screenful does.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::fit::{broken, columns, cut_end, cut_start, one_line, printable, shown_reason, wrapped};
use crate::frame::Room;
use crate::highlight;
use crate::keys_line::KeysLine;
use crate::theme;
use crate::window::Window;
use lithium_client::comments::{Comment, Point, QuotedLine, Rows, Side, Sign};
use lithium_client::data::{Change, Contents, Cut, Diff, FileDiff, Since};
use lithium_client::keys::Hint;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use opentui::syntax::SyntaxTheme;
use opentui::widget::DiffColors;
use std::collections::BTreeMap;
use std::ops::{Range, RangeInclusive};
use std::sync::Arc;

const SIDE_BY_SIDE_LEAST: u16 = 80;

/// How many files from the last one read the chosen file is when those that follow are wanted, so that they are read
/// before the user steps to them.
const AHEAD: usize = 10;

enum State {
    Reading,
    Read(Diff),
    Refused(String),
}

/// It fills a pane of `room` under the pane's bar of one row and above the keys line `named`, whose rows it leaves.
pub struct DiffView {
    pub view: View,
    notes: Text,
    files: View,
    rule: Text,
    rows: View,
    named: KeysLine,
    state: State,
    /// As the daemon sent it, since two paths may show alike once cleaned.
    keep: Option<String>,
    sent: Vec<String>,
    chosen: usize,
    /// Each row of the change drawn is marked by the place of the line it shows, so that a click marks that line.
    change: Window<usize>,
    listed: Window<usize>,
    side_by_side: bool,
    laid: Option<FileLayout>,
    room: Room,
    /// Offered only where a comment can be sent with a message, which a pull request's pane is not.
    marks: bool,
    /// Where marking lines for a comment began and where it is now, as places among the chosen file's lines.
    marking: Option<(usize, usize)>,
    /// Those waiting on this diff's changes, shown under their lines.
    comments: Vec<Comment>,
    /// Rows its pane keeps below the change.
    below: usize,
    /// The change's rows drawn last.
    shown: Range<usize>,
    /// Why the files after those read are not, for a diff that comes a part at a time.
    unread: Option<String>,
}

/// The view's own keys that do something as it shows now, for its pane to name among the pane's.
pub struct Hints {
    pub file: Option<Hint>,
    pub way: Option<Hint>,
    pub scroll: Option<Hint>,
    /// Marking lines for a comment, or beginning to.
    pub marking: Vec<Hint>,
}

/// What marking lines asks of the pane.
#[derive(Debug, PartialEq, Eq)]
pub enum MarkRequest {
    /// To write a comment on the lines marked.
    Write,
    Remove(Comment),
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

/// A header's number is read as no more than `u32::MAX`, and a hunk holds fewer lines than a `usize` counts, so no
/// count overflows.
type Number = u64;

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Context,
    Added,
    Removed,
    /// Git's note that the line before it has no line break at its end.
    Note,
}

#[derive(Clone, Copy)]
enum Tone {
    Hunk,
    Said,
    /// A comment, indented by this many columns to stand under the lines' text.
    Comment(usize),
}

enum HunkLine<'a> {
    Header { old: Number, new: Number, text: &'a str },
    Line(Kind, &'a str),
}

/// A line of a file's change, numbered as its sides number it. Git's notes are none.
struct NumberedLine<'a> {
    kind: Kind,
    old: Option<Number>,
    new: Option<Number>,
    text: &'a str,
}

impl DiffView {
    pub fn new(app: &App, room: &Room, named: &KeysLine, clicks: &Clicks) -> Self {
        let notes = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let files = View::new(app).column().overflow(Overflow::Hidden);
        let rule = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().grow(1.0).overflow(Overflow::Hidden);
        let view = View::new(app).column().grow(1.0).child(&notes).child(&files).child(&rule).child(&rows);
        let (change, listed) = (Window::over(clicks, &view), Window::over(clicks, &files));
        Self {
            view,
            notes,
            files,
            rule,
            rows,
            named: named.clone(),
            state: State::Reading,
            keep: None,
            sent: Vec::new(),
            chosen: 0,
            change,
            listed,
            side_by_side: false,
            laid: None,
            room: room.clone(),
            marks: false,
            marking: None,
            comments: Vec::new(),
            below: 0,
            shown: 0..0,
            unread: None,
        }
    }

    /// Lets the user mark lines to comment on.
    pub fn marks_lines(mut self) -> Self {
        self.marks = true;
        self
    }

    /// Until answered. Where `kept`, the file chosen stays chosen by its path if the answer still has it; else the
    /// first file is.
    pub fn read(&mut self, kept: bool) {
        if !kept {
            self.forget();
        } else if let State::Read(_) = &self.state {
            self.keep = self.sent.get(self.chosen).cloned();
        }
        self.state = State::Reading;
        self.laid = None;
        self.marking = None;
        self.unread = None;
    }

    /// Which file was chosen, and where it was scrolled to.
    pub fn forget(&mut self) {
        (self.chosen, self.keep, self.marking) = (0, None, None);
        self.change.to_first();
        self.listed.to_first();
    }

    pub fn marking(&self) -> bool {
        self.marking.is_some()
    }

    pub fn stop_marking(&mut self) {
        self.marking = None;
    }

    /// Those that `comments` holds of this diff's files are shown under their lines.
    pub fn show_comments(&mut self, comments: Vec<Comment>) {
        self.comments = comments;
    }

    pub fn leave_below(&mut self, rows: usize) {
        self.below = rows;
    }

    /// The lines marked, with `text` said of them in `section`.
    pub fn comment(&self, section: &str, text: &str) -> Option<Comment> {
        let (file, lines, marked) = (self.chosen_file()?, self.chosen_lines()?, self.marked()?);
        let quoted: Vec<QuotedLine> = lines[marked.clone()].iter().map(quoted).collect();
        let rows = Rows { first: *marked.start() as u64, last: *marked.end() as u64 };
        Comment::new(&file.path, section, rows, &quoted, text)
    }

    /// Where it is about lines this diff no longer shows, `None`.
    pub fn marked_label(&self) -> Option<String> {
        self.comment("", "").map(|comment| comment.label())
    }

    fn marked(&self) -> Option<RangeInclusive<usize>> {
        self.marking.map(|(from, at)| from.min(at)..=from.max(at))
    }

    fn chosen_file(&self) -> Option<&FileDiff> {
        match &self.state {
            State::Read(diff) => diff.files.get(self.chosen),
            _ => None,
        }
    }

    fn chosen_lines(&self) -> Option<Vec<NumberedLine<'_>>> {
        match &self.chosen_file()?.contents {
            Contents::Hunks(hunks) => Some(numbered(&hunked(hunks))),
            _ => None,
        }
    }

    fn line_count(&self) -> usize {
        self.chosen_lines().map_or(0, |lines| lines.len())
    }

    /// The comments on the chosen file, by the places of their lines now.
    fn placed(&self) -> Vec<(RangeInclusive<usize>, &Comment)> {
        let (Some(file), Some(lines)) = (self.chosen_file(), self.chosen_lines()) else { return Vec::new() };
        let on_file = self.comments.iter().filter(|comment| comment.path == file.path);
        on_file
            .filter_map(|comment| Some((place(&lines, comment.first)?..=place(&lines, comment.last)?, comment)))
            .collect()
    }

    /// The latest comment on lines that hold the place `at`.
    fn comment_at(&self, at: usize) -> Option<Comment> {
        let placed = self.placed();
        placed.into_iter().rev().find(|(lines, _)| lines.contains(&at)).map(|(_, comment)| comment.clone())
    }

    fn mark(&mut self, key: &KeyEvent) -> Option<Option<MarkRequest>> {
        let (from, at) = self.marking?;
        let last = self.line_count().checked_sub(1)?;
        if key.matches("enter") {
            return Some(Some(MarkRequest::Write));
        }
        if key.matches("x") {
            return Some(self.comment_at(at).map(MarkRequest::Remove));
        }
        let page = self.shown.len().max(1);
        let to = |by: isize| at.saturating_add_signed(by).min(last);
        let (from, at) = match () {
            () if key.matches("shift+up") => (from, to(-1)),
            () if key.matches("shift+down") => (from, to(1)),
            () if key.matches("up") => (to(-1), to(-1)),
            () if key.matches("down") => (to(1), to(1)),
            () if key.matches("pageup") => (to(-page.cast_signed()), to(-page.cast_signed())),
            () if key.matches("pagedown") => (to(page.cast_signed()), to(page.cast_signed())),
            () if key.matches("home") => (0, 0),
            () if key.matches("end") => (last, last),
            () => return None,
        };
        self.marking = Some((from, at));
        Some(None)
    }

    /// The line at the top of the change as it shows, or the file's first.
    fn begin_marking(&mut self) {
        let Some(laid) = &self.laid else { return };
        let top = laid.rows.get(self.shown.clone()).and_then(|rows| rows.iter().find_map(|row| row.lines().next()));
        if let Some(at) = top.or_else(|| (self.line_count() > 0).then_some(0)) {
            self.marking = Some((at, at));
        }
    }

    /// Returns whether it was taken: only the first answer to a read is.
    pub fn answered(&mut self, app: &App, said: Result<&Diff, &str>) -> bool {
        if !matches!(self.state, State::Reading) {
            return false;
        }
        self.state = match said {
            Ok(diff) => {
                self.sent = diff.files.iter().map(|file| file.path.clone()).collect();
                let kept = self.keep.take().and_then(|path| self.sent.iter().position(|sent| *sent == path));
                self.chosen = kept.unwrap_or(self.chosen).min(diff.files.len().saturating_sub(1));
                State::Read(cleaned(app, diff))
            }
            Err(reason) => refused(app, reason),
        };
        self.laid = None;
        true
    }

    pub fn unanswered(&mut self, app: &App, why: &str) {
        if matches!(self.state, State::Reading) {
            self.state = refused(app, why);
        }
    }

    /// The files after those read, for a diff that comes a part at a time, or why they could not be read.
    pub fn more(&mut self, app: &App, said: Result<&Diff, &str>) {
        let State::Read(diff) = &mut self.state else { return };
        match said {
            Ok(more) => {
                self.sent.extend(more.files.iter().map(|file| file.path.clone()));
                diff.files.extend(cleaned(app, more).files);
            }
            Err(reason) => self.unread = Some(shown_reason(app, reason)),
        }
    }

    /// Whether the chosen file is near enough the last one read for those that follow to be wanted.
    pub fn nears_last(&self) -> bool {
        self.chosen + AHEAD >= self.files_read()
    }

    /// What it is of, once read.
    pub fn since(&self) -> Option<&Since> {
        match &self.state {
            State::Read(diff) => Some(&diff.since),
            _ => None,
        }
    }

    /// For its pane's bar.
    pub fn status(&self) -> String {
        match &self.state {
            State::Reading => "reading".to_owned(),
            State::Refused(_) => String::new(),
            State::Read(diff) if diff.files.len() == 1 => "1 file".to_owned(),
            State::Read(diff) => format!("{} files", diff.files.len()),
        }
    }

    /// While lines are marked, the keys that move the mark, Enter, and X; else C, which begins marking. `None` for any
    /// other key, which [`Self::key`] takes.
    pub fn mark_key(&mut self, app: &App, key: &KeyEvent) -> Option<Option<MarkRequest>> {
        if let Some(marked) = self.mark(key) {
            return Some(marked);
        }
        if !(self.marks && self.marking.is_none() && key.matches("c")) {
            return None;
        }
        self.chosen_rows(app);
        self.begin_marking();
        Some(None)
    }

    pub fn key(&mut self, app: &App, key: &KeyEvent) -> bool {
        // Too narrow for two sides, s would change nothing, so it keeps what was chosen for a wider terminal.
        if key.matches("s") {
            if self.room.width() >= SIDE_BY_SIDE_LEAST {
                self.side_by_side = !self.side_by_side;
                self.change.to_first();
            }
            return true;
        }
        let files = self.files_read();
        let step = |chosen: usize, by: isize| chosen.saturating_add_signed(by).min(files.saturating_sub(1));
        if key.matches("tab") || key.matches("shift+tab") {
            self.chosen = step(self.chosen, if key.matches("tab") { 1 } else { -1 });
            self.change.to_first();
            self.marking = None;
            return true;
        }
        let page = isize::try_from(self.parts(app).change).unwrap_or(1).max(1);
        let by = match () {
            () if key.matches("up") => -1,
            () if key.matches("down") => 1,
            () if key.matches("pageup") => -page,
            () if key.matches("pagedown") => page,
            () if key.matches("home") => isize::MIN,
            () if key.matches("end") => isize::MAX,
            () => return false,
        };
        self.change.scroll(by);
        true
    }

    /// A line clicked is marked, as C marks the line at the top, or, while lines are marked, the marking reaches it.
    pub fn point(&mut self, row: RowClick) -> Option<PointerAction> {
        if let Some(line) = self.change.pointed(row).filter(|_| self.marks) {
            self.marking = Some(self.marking.map_or((line, line), |(from, _)| (from, line)));
            return Some(PointerAction::Marked);
        }
        let chosen = self.listed.pointed(row)?;
        if chosen != self.chosen {
            self.marking = None;
        }
        self.chosen = chosen;
        self.change.to_first();
        Some(PointerAction::Marked)
    }

    /// The keys line, naming the keys `keys` gives from the view's own. Its keys name scrolling only where the change
    /// scrolls in the rows the keys leave it, so they are named again if their rows changed.
    pub fn keys_line(&mut self, app: &App, keys: impl Fn(Hints) -> Vec<Hint>) -> Vec<Span<'static>> {
        let (width, rows) = (usize::from(self.room.width()), self.keys_rows());
        let named = keys(self.hints(app));
        let line = self.named.row(app, named, width);
        if self.keys_rows() == rows {
            return line;
        }
        let named = keys(self.hints(app));
        self.named.row(app, named, width)
    }

    fn hints(&mut self, app: &App) -> Hints {
        let (width, files, parts) = (self.room.width(), self.files_read(), self.parts(app));
        let scrolls = parts.change > 0 && self.chosen_rows(app) > parts.change;
        let other_way = if self.side_by_side { Hint::own("s", "one column") } else { Hint::own("s", "side by side") };
        let marking = match self.marking {
            Some((_, at)) => {
                let on_comment = self.comment_at(at).is_some();
                let hints = [
                    Some(Hint::own("↑↓", "line")),
                    Some(Hint::own("shift+↑↓", "more lines")),
                    Some(Hint::own("enter", "comment")),
                    on_comment.then_some(Hint::own("x", "remove comment")),
                ];
                hints.into_iter().flatten().collect()
            }
            None if self.marks && self.line_count() > 0 => vec![Hint::own("c", "comment")],
            None => Vec::new(),
        };
        Hints {
            file: (files > 1).then_some(Hint::own("tab", "file")),
            way: (files > 0 && width >= SIDE_BY_SIDE_LEAST).then_some(other_way),
            scroll: (scrolls && self.marking.is_none()).then_some(Hint::own("↑↓", "scroll")),
            marking,
        }
    }

    fn parts(&self, app: &App) -> Parts {
        let (width, height) = self.room.size();
        let notes = self.notes(app, width).len();
        let files = self.files_read();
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

    pub fn files_read(&self) -> usize {
        match &self.state {
            State::Read(diff) => diff.files.len(),
            _ => 0,
        }
    }

    fn shows_side_by_side(&self, width: u16) -> bool {
        self.side_by_side && width >= SIDE_BY_SIDE_LEAST
    }

    /// Notes that say the changes shown are not all of them never give way: on a short page each keeps one line, cut to
    /// fit, and the change gives way instead.
    fn notes(&self, app: &App, width: u16) -> Vec<String> {
        let mut partial = Vec::new();
        if let State::Read(diff) = &self.state {
            if let Since::Now(_) = diff.since {
                partial.push("This thread has no record of the commit it started at, so these are the changes since the commit its folder is at now.".to_owned());
            }
            for cut in &diff.cut {
                partial.push(match cut {
                    Cut::Long { bytes, every_file: true } => format!(
                        "The changes are longer than the {} the daemon reads or sends, so those it did not reach show no lines.",
                        size(*bytes)
                    ),
                    Cut::Long { bytes, every_file: false } => format!(
                        "The changes are longer than the {} the daemon reads or sends, so some files are not listed and those it did not reach show no lines.",
                        size(*bytes)
                    ),
                    Cut::Untracked { listed } => {
                        format!("Only the first {listed} files Git does not track are listed.")
                    }
                });
            }
            if let Some(why) = &self.unread {
                partial.push(format!("The files after these could not be read: {why}"));
            }
        }
        let narrow = (self.side_by_side && width < SIDE_BY_SIDE_LEAST)
            .then(|| format!("Side by side needs {SIDE_BY_SIDE_LEAST} columns, so this shows one column."));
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

    pub fn draw(&mut self, app: &App) {
        let theme = app.theme();
        self.notes.fg(theme.warning);
        self.rule.fg(theme.border);
        let width = self.room.width();
        let inside = usize::from(width).saturating_sub(2);
        let notes = self.notes(app, width);
        self.notes
            .set_text(notes.join("\n"))
            .height(u16::try_from(notes.len()).unwrap_or(0))
            .visible(!notes.is_empty());
        let parts = self.parts(app);
        self.files.clear();
        self.rows.clear();
        let said = match &self.state {
            State::Reading => Some(("Reading the changes…".to_owned(), theme.muted)),
            State::Refused(why) => Some((why.clone(), theme.error)),
            State::Read(diff) if diff.files.is_empty() => {
                let since = match diff.since {
                    Since::Started(_) => "Nothing has changed since the thread started.",
                    Since::Now(_) => "Nothing has changed since that commit.",
                    Since::Turn(_) => "Nothing changed in this turn.",
                    Since::PullRequest => "This pull request changes no file.",
                };
                Some((since.to_owned(), theme.muted))
            }
            State::Read(_) => None,
        };
        if let Some((said, color)) = said {
            self.rule.visible(false);
            self.files.height(0);
            for line in wrapped(app, &said, inside).into_iter().take(parts.change) {
                self.rows.add(&Text::new(app, line).fg(color).padding_x(1).wrap(WrapMode::None));
            }
            return;
        }
        self.draw_files(app, parts.listed);
        self.rule.visible(parts.rule).set_text("─".repeat(usize::from(width)));
        self.draw_change(app, parts.change);
    }

    fn draw_files(&mut self, app: &App, room: usize) {
        let theme = app.theme();
        let State::Read(diff) = &self.state else { return };
        let inside = usize::from(self.room.width()).saturating_sub(2);
        let shown = self.listed.show_with(diff.files.len(), room, self.chosen);
        self.files.height(u16::try_from(room).unwrap_or(u16::MAX));
        for (number, file) in diff.files.iter().enumerate().skip(shown.start).take(shown.len()) {
            let chosen = number == self.chosen;
            let row = View::new(app).row().padding_x(1).overflow(Overflow::Hidden).height(1);
            self.listed.row(&row, number);
            if chosen {
                row.bg(theme.surface);
            }
            let counted = counts(file);
            // The mark, the letter and the gap after it, and a gap before the counts.
            let room = inside.saturating_sub(4 + columns(app, &counted) + usize::from(!counted.is_empty()));
            let path = cut_start(app, &path_shown(file), room);
            let mark = Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None);
            let (letter, color) = letter(file.change, &theme, &crate::theme::diff(&theme));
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
    fn chosen_rows(&mut self, app: &App) -> usize {
        let State::Read(diff) = &self.state else { return 0 };
        let Some(file) = diff.files.get(self.chosen) else { return 0 };
        let width = self.room.width();
        let side_by_side = self.shows_side_by_side(width);
        let comments: Vec<Comment> =
            self.comments.iter().filter(|comment| comment.path == file.path).cloned().collect();
        let syntax = theme::syntax();
        let colored = |laid: &FileLayout| laid.file == self.chosen && Arc::ptr_eq(&laid.syntax, &syntax);
        let laid = self.laid.take();
        let fresh = laid.as_ref().is_some_and(|laid| {
            colored(laid) && (laid.width, laid.side_by_side, &laid.comments) == (width, side_by_side, &comments)
        });
        self.laid = match laid {
            Some(laid) if fresh => Some(laid),
            laid => {
                let colored = laid.filter(colored).map(|laid| laid.colored);
                Some(lay_out(app, file, self.chosen, (width, side_by_side), (syntax, colored), comments))
            }
        };
        self.laid.as_ref().map_or(0, |laid| laid.rows.len())
    }

    fn draw_change(&mut self, app: &App, room: usize) {
        if self.chosen_rows(app) == 0 {
            return;
        }
        let laid = self.laid.as_ref().expect("laid out above");
        let marked = self.marked();
        let at = self.marking.map(|(_, at)| at);
        let showing = |row: &Row| at.is_some_and(|at| row.lines().any(|line| line == at));
        let first = laid.rows.iter().position(showing);
        let last = laid.rows.iter().rposition(showing);
        let mark = at.zip(first.zip(last)).map(|(at, (first, last))| (at, first..last + 1));
        self.shown = self.change.show(laid.rows.len(), room, mark);
        for row in &laid.rows[self.shown.clone()] {
            self.rows.add(&self.drawn(app, laid, row, marked.as_ref()));
        }
    }

    fn drawn(&self, app: &App, laid: &FileLayout, row: &Row, marked: Option<&RangeInclusive<usize>>) -> View {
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
                if let Some(at) = at.filter(|_| self.marks) {
                    self.change.row(&line, at);
                }
            }
            Row::Pair(left, right) => {
                let (left_width, right_width) = halves(self.room.width());
                line.add(&self.pane(app, laid, left.as_ref(), left_width, marked));
                line.add(&Text::new(app, " │ ").fg(theme.border).shrink(0.0).wrap(WrapMode::None));
                line.add(&self.pane(app, laid, right.as_ref(), right_width, marked));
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
            if let Some(line) = line.filter(|_| self.marks) {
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

fn size(bytes: u64) -> String {
    match bytes {
        bytes if bytes >= 1024 * 1024 && bytes % (1024 * 1024) == 0 => format!("{} MiB", bytes / (1024 * 1024)),
        bytes if bytes >= 1024 && bytes % 1024 == 0 => format!("{} KiB", bytes / 1024),
        bytes => format!("{bytes} bytes"),
    }
}

fn counts(file: &FileDiff) -> String {
    match (&file.lines, &file.contents) {
        (Some(lines), _) => format!("+{} -{}", lines.added, lines.removed),
        (None, Contents::Binary) => "binary".to_owned(),
        (None, _) => String::new(),
    }
}

fn path_shown(file: &FileDiff) -> String {
    match &file.from {
        Some(from) => format!("{from} → {}", file.path),
        None => file.path.clone(),
    }
}

fn cleaned(app: &App, diff: &Diff) -> Diff {
    let since = match &diff.since {
        Since::Started(commit) => Since::Started(one_line(app, commit)),
        Since::Now(commit) => Since::Now(one_line(app, commit)),
        Since::Turn(turn) => Since::Turn(*turn),
        Since::PullRequest => Since::PullRequest,
    };
    let files = diff
        .files
        .iter()
        .map(|file| FileDiff {
            path: one_line(app, &file.path),
            from: file.from.as_deref().map(|from| one_line(app, from)),
            ..file.clone()
        })
        .collect();
    Diff { since, files, cut: diff.cut.clone() }
}

fn refused(app: &App, reason: &str) -> State {
    State::Refused(format!("Cannot show the changes: {}", shown_reason(app, reason)))
}

fn letter(change: Change, theme: &Theme, colors: &DiffColors) -> (&'static str, Color) {
    match change {
        Change::Added => ("A", colors.added_sign),
        Change::Deleted => ("D", colors.removed_sign),
        Change::Modified => ("M", theme.warning),
        Change::Renamed => ("R", theme.accent),
        Change::Copied => ("C", theme.accent),
        Change::TypeChanged => ("T", theme.warning),
        Change::Unmerged => ("U", theme.error),
        Change::Untracked => ("?", colors.added_sign),
    }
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

fn said(file: &FileDiff) -> Option<String> {
    Some(match &file.contents {
        Contents::Hunks(hunks) if !hunks.is_empty() => return None,
        Contents::Hunks(_) => match (&file.from, file.change) {
            (Some(from), Change::Renamed) => format!("Renamed from {from}, with no line changed."),
            (Some(from), _) => format!("Copied from {from}, with no line changed."),
            (None, Change::Added | Change::Untracked) => "An empty file.".to_owned(),
            (None, Change::Deleted) => "An empty file, deleted.".to_owned(),
            (None, _) => "No line changed: only how Git keeps the file did.".to_owned(),
        },
        Contents::Binary => "A binary file, whose contents do not show.".to_owned(),
        Contents::TooLarge => "Its change is longer than the daemon shows of one file.".to_owned(),
        Contents::Repository => "A repository of its own, whose files do not show.".to_owned(),
        Contents::Unread => "Not read, as a note above says.".to_owned(),
        Contents::Unreadable => "The daemon could not read it.".to_owned(),
        Contents::Withheld => match file.lines {
            Some(_) => "GitHub lists this file without its lines, as its change is too long.".to_owned(),
            None => "GitHub lists this file without lines: it is binary, or none of its lines changed.".to_owned(),
        },
    })
}

fn lay_out(
    app: &App,
    file: &FileDiff,
    number: usize,
    (width, side_by_side): (u16, bool),
    (syntax, colored): (Arc<SyntaxTheme>, Option<Vec<LineColors>>),
    comments: Vec<Comment>,
) -> FileLayout {
    let inside = usize::from(width).saturating_sub(2);
    let laid = |colored, digits, rows| FileLayout {
        file: number,
        width,
        side_by_side,
        syntax,
        colored,
        digits,
        rows,
        comments: Vec::new(),
    };
    if let Some(said) = said(file) {
        let rows = wrapped(app, &said, inside).into_iter().map(|line| Row::Whole(line, Tone::Said)).collect();
        return laid(Vec::new(), 1, rows);
    }
    let Contents::Hunks(hunks) = &file.contents else { unreachable!("only hunks have nothing said of them") };
    let hunked = hunked(hunks);
    let colored = colored.unwrap_or_else(|| color(&hunked, &file.path));
    let digits = digits(&hunked);
    let mut rows = Vec::new();
    // Where a comment's lines' text begins.
    let indent = if side_by_side {
        let (left, right) = halves(width);
        // The number, a space, the sign, and a space.
        let text = |side: usize| side.saturating_sub(digits + 3);
        pair_rows(app, &hunked, &colored, inside, (text(left), text(right)), &mut rows);
        digits + 3
    } else {
        // Two numbers, a space after each, the sign, and a space.
        let room = inside.saturating_sub(2 * digits + 4);
        let (mut old, mut new, mut at) = (0, 0, 0);
        for (line, colored) in hunked.iter().zip(&colored) {
            match line {
                HunkLine::Header { old: from, new: to, text } => {
                    (old, new) = (*from, *to);
                    rows.extend(
                        broken(app, &printable(text), inside).into_iter().map(|piece| Row::Whole(piece, Tone::Hunk)),
                    );
                }
                HunkLine::Line(kind, text) => {
                    let numbers = match kind {
                        Kind::Context => (Some(old), Some(new)),
                        Kind::Added => (None, Some(new)),
                        Kind::Removed => (Some(old), None),
                        Kind::Note => (None, None),
                    };
                    old += Number::from(matches!(kind, Kind::Context | Kind::Removed));
                    new += Number::from(matches!(kind, Kind::Context | Kind::Added));
                    let line = (*kind != Kind::Note).then_some(at);
                    at += usize::from(line.is_some());
                    let shown = colored.side(*kind == Kind::Removed);
                    for (piece, text) in pieces(app, text, shown, room).into_iter().enumerate() {
                        let (old, new) = if piece == 0 { numbers } else { (None, None) };
                        rows.push(Row::Line { old, new, kind: *kind, text, line });
                    }
                }
            }
        }
        2 * digits + 4
    };
    set_comments(app, &numbered(&hunked), &comments, (indent, inside), &mut rows);
    FileLayout { comments, ..laid(colored, digits, rows) }
}

/// Each under the last row that shows its last line, as T3 Code shows a comment under the lines it is on.
fn set_comments(
    app: &App,
    lines: &[NumberedLine],
    comments: &[Comment],
    (indent, inside): (usize, usize),
    rows: &mut Vec<Row>,
) {
    let room = inside.saturating_sub(indent + 2);
    let mut under: BTreeMap<usize, Vec<Row>> = BTreeMap::new();
    for comment in comments {
        let Some(last) = place(lines, comment.last) else { continue };
        let Some(row) = rows.iter().rposition(|row| row.lines().any(|line| line == last)) else { continue };
        let said = wrapped(app, &format!("{}: {}", comment.lines(), comment.text), room);
        let said = said.into_iter().enumerate().map(|(at, piece)| {
            let bar = if at == 0 { "┃" } else { " " };
            Row::Whole(format!("{bar} {piece}"), Tone::Comment(indent))
        });
        under.entry(row).or_default().extend(said);
    }
    if under.is_empty() {
        return;
    }
    for (at, row) in std::mem::take(rows).into_iter().enumerate() {
        rows.push(row);
        rows.extend(under.remove(&at).into_iter().flatten());
    }
}

/// Where a line is among `lines`, by its number on its side, or else on the other side, as T3 Code finds one.
fn place(lines: &[NumberedLine], point: Point) -> Option<usize> {
    let on = |side: Side| {
        lines.iter().position(|line| match side {
            Side::Old => line.old == Some(point.number),
            Side::New => line.new == Some(point.number),
        })
    };
    let other = match point.side {
        Side::Old => Side::New,
        Side::New => Side::Old,
    };
    on(point.side).or_else(|| on(other))
}

fn numbered<'a>(hunked: &[HunkLine<'a>]) -> Vec<NumberedLine<'a>> {
    let (mut old, mut new, mut lines) = (0, 0, Vec::new());
    for line in hunked {
        match *line {
            HunkLine::Header { old: from, new: to, .. } => (old, new) = (from, to),
            HunkLine::Line(Kind::Note, _) => {}
            HunkLine::Line(kind, text) => {
                let (on_old, on_new) = (kind != Kind::Added, kind != Kind::Removed);
                lines.push(NumberedLine { kind, old: on_old.then_some(old), new: on_new.then_some(new), text });
                old += Number::from(on_old);
                new += Number::from(on_new);
            }
        }
    }
    lines
}

fn quoted(line: &NumberedLine) -> QuotedLine {
    let sign = match line.kind {
        Kind::Added => Sign::Added,
        Kind::Removed => Sign::Removed,
        Kind::Context | Kind::Note => Sign::Unchanged,
    };
    QuotedLine { sign, old: line.old, new: line.new, text: line.text.to_owned() }
}

#[derive(Clone, Copy)]
struct VisibleLine<'a> {
    number: Option<Number>,
    kind: Kind,
    text: &'a str,
    line: Option<usize>,
    colored: &'a [Span<'static>],
}

fn pair_rows(
    app: &App,
    hunked: &[HunkLine],
    colored: &[LineColors],
    inside: usize,
    room: (usize, usize),
    rows: &mut Vec<Row>,
) {
    let (mut old, mut new, mut at) = (0, 0, 0);
    // The lines removed and added since the last line on both sides, which pair up once the next comes.
    let (mut removed, mut added): (Vec<VisibleLine>, Vec<VisibleLine>) = (Vec::new(), Vec::new());
    let flush = |removed: &mut Vec<VisibleLine>, added: &mut Vec<VisibleLine>, rows: &mut Vec<Row>| {
        for at in 0..removed.len().max(added.len()) {
            pair(app, removed.get(at).copied(), added.get(at).copied(), room, rows);
        }
        removed.clear();
        added.clear();
    };
    for (line, colored) in hunked.iter().zip(colored) {
        match *line {
            HunkLine::Header { old: from, new: to, text } => {
                flush(&mut removed, &mut added, rows);
                (old, new) = (from, to);
                let pieces = broken(app, &printable(text), inside);
                rows.extend(pieces.into_iter().map(|piece| Row::Whole(piece, Tone::Hunk)));
            }
            HunkLine::Line(Kind::Removed, text) => {
                if !added.is_empty() {
                    flush(&mut removed, &mut added, rows);
                }
                let line = Some(at);
                removed.push(VisibleLine { number: Some(old), kind: Kind::Removed, text, line, colored: &colored.old });
                (old, at) = (old + 1, at + 1);
            }
            HunkLine::Line(Kind::Added, text) => {
                added.push(VisibleLine {
                    number: Some(new),
                    kind: Kind::Added,
                    text,
                    line: Some(at),
                    colored: &colored.new,
                });
                (new, at) = (new + 1, at + 1);
            }
            // Belongs to the line before it: on its side, or on both after a line on both.
            HunkLine::Line(Kind::Note, text) => {
                let note = VisibleLine { number: None, kind: Kind::Note, text, line: None, colored: &[] };
                match (removed.is_empty(), added.is_empty()) {
                    (_, false) => added.push(note),
                    (false, true) => removed.push(note),
                    (true, true) => pair(app, Some(note), Some(note), room, rows),
                }
            }
            HunkLine::Line(Kind::Context, text) => {
                flush(&mut removed, &mut added, rows);
                let side = |number, colored| {
                    Some(VisibleLine { number: Some(number), kind: Kind::Context, text, line: Some(at), colored })
                };
                pair(app, side(old, &colored.old), side(new, &colored.new), room, rows);
                (old, new, at) = (old + 1, new + 1, at + 1);
            }
        }
    }
    flush(&mut removed, &mut added, rows);
}

fn pair(app: &App, left: Option<VisibleLine>, right: Option<VisibleLine>, room: (usize, usize), rows: &mut Vec<Row>) {
    let pieces = |side: Option<VisibleLine>, room: usize| -> Vec<Half> {
        let Some(VisibleLine { number, kind, text, line, colored }) = side else { return Vec::new() };
        let pieces = pieces(app, text, colored, room).into_iter().enumerate();
        pieces.map(|(at, text)| Half { number: number.filter(|_| at == 0), kind, text, line }).collect()
    };
    let (mut left, mut right) = (pieces(left, room.0).into_iter(), pieces(right, room.1).into_iter());
    loop {
        match (left.next(), right.next()) {
            (None, None) => break,
            (one, other) => rows.push(Row::Pair(one, other)),
        }
    }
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

/// Each side's lines are read as one text, as the file reads before the change and after it, so that a line inside a
/// comment or a string that began lines before is colored as one.
fn color(hunked: &[HunkLine], path: &str) -> Vec<LineColors> {
    let mut colored: Vec<LineColors> = hunked.iter().map(|_| LineColors::default()).collect();
    for old in [true, false] {
        let on = |kind: Kind| kind == Kind::Context || kind == if old { Kind::Removed } else { Kind::Added };
        let (at, lines): (Vec<usize>, Vec<String>) = (hunked.iter().enumerate())
            .filter_map(|(at, line)| match line {
                HunkLine::Line(kind, text) if on(*kind) => Some((at, printable(text))),
                _ => None,
            })
            .unzip();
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

fn hunked(hunks: &str) -> Vec<HunkLine<'_>> {
    hunks
        .split_inclusive('\n')
        .map(|line| line.strip_suffix('\n').unwrap_or(line))
        .map(|line| match line.as_bytes().first() {
            Some(b'@') => {
                let number = |mark: char| {
                    let from = line.find(mark)? + 1;
                    let digits = line[from..].split(|char: char| !char.is_ascii_digit()).next()?;
                    digits.parse::<u32>().ok().map(Number::from)
                };
                HunkLine::Header { old: number('-').unwrap_or(0), new: number('+').unwrap_or(0), text: line }
            }
            // Each mark Git starts a line with is one byte.
            Some(b'+') => HunkLine::Line(Kind::Added, &line[1..]),
            Some(b'-') => HunkLine::Line(Kind::Removed, &line[1..]),
            Some(b' ') => HunkLine::Line(Kind::Context, &line[1..]),
            Some(b'\\') => HunkLine::Line(Kind::Note, line),
            // A line Git would not write, shown whole.
            _ => HunkLine::Line(Kind::Context, line),
        })
        .collect()
}

fn digits(hunked: &[HunkLine]) -> usize {
    let (mut most, mut old, mut new) = (1, 0, 0);
    for line in hunked {
        let numbered = match line {
            HunkLine::Header { old: from, new: to, .. } => {
                (old, new) = (*from, *to);
                continue;
            }
            HunkLine::Line(Kind::Context, _) => (Some(&mut old), Some(&mut new)),
            HunkLine::Line(Kind::Removed, _) => (Some(&mut old), None),
            HunkLine::Line(Kind::Added, _) => (None, Some(&mut new)),
            HunkLine::Line(Kind::Note, _) => (None, None),
        };
        for number in [numbered.0, numbered.1].into_iter().flatten() {
            most = most.max(*number);
            *number += 1;
        }
    }
    most.to_string().len()
}
