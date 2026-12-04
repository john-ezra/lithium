//! A diff's files and the chosen file's change, in one column or side by side, as the changes pane and a pull request's
//! pane both show one. What the daemon sends is from outside, so it is cleaned once, where it enters the view: each path
//! and a reason as one line each as they are taken, and each line of a change through [`printable`] as it is laid out
//! in rows. Only the rows that fit are given widgets, so a change of thousands of lines costs what a screenful does.

use crate::click::{Clicked, Clicks, Pointed};
use crate::fit::{broken, columns, cut_end, cut_start, one_line, printable, shown_reason, wrapped};
use crate::frame::Room;
use crate::highlight;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::theme;
use crate::window::Window;
use lithium_protocol::{Change, Contents, Cut, Diff, FileDiff, Since};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use opentui::syntax::SyntaxTheme;
use opentui::widget::DiffColors;
use std::sync::Arc;

const SIDE_BY_SIDE_LEAST: u16 = 80;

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
    change: Window,
    listed: Window<usize>,
    side_by_side: bool,
    laid: Option<Laid>,
    room: Room,
}

/// The view's own keys that do something as it shows now, for its pane to name among the pane's.
pub struct Hints {
    pub file: Option<Hint>,
    pub way: Option<Hint>,
    pub scroll: Option<Hint>,
}

struct Parts {
    listed: usize,
    rule: bool,
    change: usize,
}

struct Laid {
    file: usize,
    width: u16,
    side_by_side: bool,
    /// What its code was colored in, and each of its lines' colors, which a new width or way lays out again as they
    /// are.
    syntax: Arc<SyntaxTheme>,
    colored: Vec<Colored>,
    digits: usize,
    rows: Vec<Row>,
}

/// A header's number is read as no more than `u32::MAX`, and a hunk holds fewer lines than a `usize` counts, so no
/// count overflows.
type Number = u64;

enum Row {
    Whole(String, Tone),
    /// Numbers only on a line's first piece.
    Line {
        old: Option<Number>,
        new: Option<Number>,
        kind: Kind,
        text: Vec<Span<'static>>,
    },
    Pair(Option<Half>, Option<Half>),
}

struct Half {
    number: Option<Number>,
    kind: Kind,
    text: Vec<Span<'static>>,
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
}

enum Hunked<'a> {
    Header { old: Number, new: Number, text: &'a str },
    Line(Kind, &'a str),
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
        }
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
    }

    /// Which file was chosen, and where it was scrolled to.
    pub fn forget(&mut self) {
        (self.chosen, self.keep) = (0, None);
        self.change.to_first();
        self.listed.to_first();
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

    pub fn key(&mut self, app: &App, key: &KeyEvent) {
        // Too narrow for two sides, s would change nothing, so it keeps what was chosen for a wider terminal.
        if key.matches("s") {
            if self.room.width() >= SIDE_BY_SIDE_LEAST {
                self.side_by_side = !self.side_by_side;
                self.change.to_first();
            }
            return;
        }
        let files = self.files_read();
        let step = |chosen: usize, by: isize| chosen.saturating_add_signed(by).min(files.saturating_sub(1));
        if key.matches("tab") || key.matches("shift+tab") {
            self.chosen = step(self.chosen, if key.matches("tab") { 1 } else { -1 });
            self.change.to_first();
            return;
        }
        let page = isize::try_from(self.parts(app).change).unwrap_or(1).max(1);
        let by = match () {
            () if key.matches("up") => -1,
            () if key.matches("down") => 1,
            () if key.matches("pageup") => -page,
            () if key.matches("pagedown") => page,
            () if key.matches("home") => isize::MIN,
            () if key.matches("end") => isize::MAX,
            () => return,
        };
        self.change.scroll(by);
    }

    pub fn point(&mut self, row: Clicked) -> Option<Pointed> {
        self.chosen = self.listed.pointed(row)?;
        self.change.to_first();
        Some(Pointed::Marked)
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
        Hints {
            file: (files > 1).then_some(Hint::own("tab", "file")),
            way: (files > 0 && width >= SIDE_BY_SIDE_LEAST).then_some(other_way),
            scroll: scrolls.then_some(Hint::own("↑↓", "scroll")),
        }
    }

    fn parts(&self, app: &App) -> Parts {
        let (width, height) = self.room.size();
        let notes = self.notes(app, width).len();
        let files = self.files_read();
        let rest = usize::from(height).saturating_sub(1 + self.keys_rows() + notes);
        if files == 0 {
            return Parts { listed: 0, rule: false, change: rest };
        }
        let listed = files.min((rest.saturating_sub(1) / 3).max(1)).min(rest);
        match rest - listed {
            left if left >= 2 => Parts { listed, rule: true, change: left - 1 },
            _ => Parts { listed: files.min(rest), rule: false, change: 0 },
        }
    }

    fn files_read(&self) -> usize {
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

    /// Lays the change out first if it has not been for this width and way.
    fn chosen_rows(&mut self, app: &App) -> usize {
        let State::Read(diff) = &self.state else { return 0 };
        let Some(file) = diff.files.get(self.chosen) else { return 0 };
        let width = self.room.width();
        let side_by_side = self.shows_side_by_side(width);
        let syntax = theme::syntax();
        let colored = |laid: &Laid| laid.file == self.chosen && Arc::ptr_eq(&laid.syntax, &syntax);
        let laid = self.laid.take();
        let fresh =
            laid.as_ref().is_some_and(|laid| colored(laid) && (laid.width, laid.side_by_side) == (width, side_by_side));
        self.laid = match laid {
            Some(laid) if fresh => Some(laid),
            laid => {
                let colored = laid.filter(colored).map(|laid| laid.colored);
                Some(lay_out(app, file, self.chosen, (width, side_by_side), syntax, colored))
            }
        };
        self.laid.as_ref().map_or(0, |laid| laid.rows.len())
    }

    fn draw_change(&mut self, app: &App, room: usize) {
        if self.chosen_rows(app) == 0 {
            return;
        }
        let laid = self.laid.as_ref().expect("laid out above");
        for row in &laid.rows[self.change.show(laid.rows.len(), room, None)] {
            self.rows.add(&self.drawn(app, laid, row));
        }
    }

    fn drawn(&self, app: &App, laid: &Laid, row: &Row) -> View {
        let theme = app.theme();
        let colors = &crate::theme::diff(&theme);
        let theme = &theme;
        let line = View::new(app).row().padding_x(1).overflow(Overflow::Hidden).height(1);
        match row {
            Row::Whole(text, tone) => {
                let color = match tone {
                    Tone::Hunk => theme.accent,
                    Tone::Said => theme.muted,
                };
                line.add(&Text::new(app, text.clone()).fg(color).wrap(WrapMode::None));
            }
            Row::Line { old, new, kind, text } => {
                line.bg(background(*kind, colors));
                let number = |number: &Option<Number>| match number {
                    Some(number) => format!("{number:>digits$}", digits = laid.digits),
                    None => " ".repeat(laid.digits),
                };
                let gutter = format!("{} {} ", number(old), number(new));
                let spans: Vec<Span<'static>> =
                    vec![gutter.fg(colors.line_number), sign(*kind, old.is_some() || new.is_some(), colors)]
                        .into_iter()
                        .chain(text_spans(text, *kind, theme))
                        .collect();
                line.add(&Text::new(app, spans).wrap(WrapMode::None));
            }
            Row::Pair(left, right) => {
                let (left_width, right_width) = halves(self.room.width());
                line.add(&self.pane(app, laid, left.as_ref(), left_width));
                line.add(&Text::new(app, " │ ").fg(theme.border).shrink(0.0).wrap(WrapMode::None));
                line.add(&self.pane(app, laid, right.as_ref(), right_width));
            }
        }
        line
    }

    fn pane(&self, app: &App, laid: &Laid, half: Option<&Half>, width: usize) -> View {
        let theme = app.theme();
        let colors = &crate::theme::diff(&theme);
        let pane = View::new(app).row().width(u16::try_from(width).unwrap_or(u16::MAX)).overflow(Overflow::Hidden);
        if let Some(Half { number, kind, text }) = half {
            pane.bg(background(*kind, colors));
            let shown = match number {
                Some(number) => format!("{number:>digits$} ", digits = laid.digits),
                None => " ".repeat(laid.digits + 1),
            };
            let spans: Vec<Span<'static>> = vec![shown.fg(colors.line_number), sign(*kind, number.is_some(), colors)]
                .into_iter()
                .chain(text_spans(text, *kind, &theme))
                .collect();
            pane.add(&Text::new(app, spans).wrap(WrapMode::None));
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
    })
}

fn lay_out(
    app: &App,
    file: &FileDiff,
    number: usize,
    (width, side_by_side): (u16, bool),
    syntax: Arc<SyntaxTheme>,
    colored: Option<Vec<Colored>>,
) -> Laid {
    let inside = usize::from(width).saturating_sub(2);
    let laid = |colored, digits, rows| Laid { file: number, width, side_by_side, syntax, colored, digits, rows };
    if let Some(said) = said(file) {
        let rows = wrapped(app, &said, inside).into_iter().map(|line| Row::Whole(line, Tone::Said)).collect();
        return laid(Vec::new(), 1, rows);
    }
    let Contents::Hunks(hunks) = &file.contents else { unreachable!("only hunks have nothing said of them") };
    let hunked = hunked(hunks);
    let colored = colored.unwrap_or_else(|| color(&hunked, &file.path));
    let digits = digits(&hunked);
    let mut rows = Vec::new();
    if side_by_side {
        let (left, right) = halves(width);
        // The number, a space, the sign, and a space.
        let text = |side: usize| side.saturating_sub(digits + 3);
        pair_rows(app, &hunked, &colored, inside, (text(left), text(right)), &mut rows);
    } else {
        // Two numbers, a space after each, the sign, and a space.
        let room = inside.saturating_sub(2 * digits + 4);
        let (mut old, mut new) = (0, 0);
        for (line, colored) in hunked.iter().zip(&colored) {
            match line {
                Hunked::Header { old: from, new: to, text } => {
                    (old, new) = (*from, *to);
                    rows.extend(
                        broken(app, &printable(text), inside).into_iter().map(|piece| Row::Whole(piece, Tone::Hunk)),
                    );
                }
                Hunked::Line(kind, text) => {
                    let numbers = match kind {
                        Kind::Context => (Some(old), Some(new)),
                        Kind::Added => (None, Some(new)),
                        Kind::Removed => (Some(old), None),
                        Kind::Note => (None, None),
                    };
                    old += Number::from(matches!(kind, Kind::Context | Kind::Removed));
                    new += Number::from(matches!(kind, Kind::Context | Kind::Added));
                    let shown = colored.side(*kind == Kind::Removed);
                    for (piece, text) in pieces(app, text, shown, room).into_iter().enumerate() {
                        let (old, new) = if piece == 0 { numbers } else { (None, None) };
                        rows.push(Row::Line { old, new, kind: *kind, text });
                    }
                }
            }
        }
    }
    laid(colored, digits, rows)
}

#[derive(Clone, Copy)]
struct Side<'a> {
    number: Option<Number>,
    kind: Kind,
    text: &'a str,
    colored: &'a [Span<'static>],
}

fn pair_rows(
    app: &App,
    hunked: &[Hunked],
    colored: &[Colored],
    inside: usize,
    room: (usize, usize),
    rows: &mut Vec<Row>,
) {
    let (mut old, mut new) = (0, 0);
    // The lines removed and added since the last line on both sides, which pair up once the next comes.
    let (mut removed, mut added): (Vec<Side>, Vec<Side>) = (Vec::new(), Vec::new());
    let flush = |removed: &mut Vec<Side>, added: &mut Vec<Side>, rows: &mut Vec<Row>| {
        for at in 0..removed.len().max(added.len()) {
            pair(app, removed.get(at).copied(), added.get(at).copied(), room, rows);
        }
        removed.clear();
        added.clear();
    };
    for (line, colored) in hunked.iter().zip(colored) {
        match *line {
            Hunked::Header { old: from, new: to, text } => {
                flush(&mut removed, &mut added, rows);
                (old, new) = (from, to);
                let pieces = broken(app, &printable(text), inside);
                rows.extend(pieces.into_iter().map(|piece| Row::Whole(piece, Tone::Hunk)));
            }
            Hunked::Line(Kind::Removed, text) => {
                if !added.is_empty() {
                    flush(&mut removed, &mut added, rows);
                }
                removed.push(Side { number: Some(old), kind: Kind::Removed, text, colored: &colored.old });
                old += 1;
            }
            Hunked::Line(Kind::Added, text) => {
                added.push(Side { number: Some(new), kind: Kind::Added, text, colored: &colored.new });
                new += 1;
            }
            // Belongs to the line before it: on its side, or on both after a line on both.
            Hunked::Line(Kind::Note, text) => {
                let note = Side { number: None, kind: Kind::Note, text, colored: &[] };
                match (removed.is_empty(), added.is_empty()) {
                    (_, false) => added.push(note),
                    (false, true) => removed.push(note),
                    (true, true) => pair(app, Some(note), Some(note), room, rows),
                }
            }
            Hunked::Line(Kind::Context, text) => {
                flush(&mut removed, &mut added, rows);
                let side = |number, colored| Some(Side { number: Some(number), kind: Kind::Context, text, colored });
                pair(app, side(old, &colored.old), side(new, &colored.new), room, rows);
                old += 1;
                new += 1;
            }
        }
    }
    flush(&mut removed, &mut added, rows);
}

fn pair(app: &App, left: Option<Side>, right: Option<Side>, room: (usize, usize), rows: &mut Vec<Row>) {
    let pieces = |side: Option<Side>, room: usize| -> Vec<Half> {
        let Some(Side { number, kind, text, colored }) = side else { return Vec::new() };
        let pieces = pieces(app, text, colored, room).into_iter().enumerate();
        pieces.map(|(at, text)| Half { number: number.filter(|_| at == 0), kind, text }).collect()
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
struct Colored {
    old: Vec<Span<'static>>,
    new: Vec<Span<'static>>,
}

impl Colored {
    fn side(&self, old: bool) -> &[Span<'static>] {
        if old { &self.old } else { &self.new }
    }
}

/// Each side's lines are read as one text, as the file reads before the change and after it, so that a line inside a
/// comment or a string that began lines before is colored as one.
fn color(hunked: &[Hunked], path: &str) -> Vec<Colored> {
    let mut colored: Vec<Colored> = hunked.iter().map(|_| Colored::default()).collect();
    for old in [true, false] {
        let on = |kind: Kind| kind == Kind::Context || kind == if old { Kind::Removed } else { Kind::Added };
        let (at, lines): (Vec<usize>, Vec<String>) = (hunked.iter().enumerate())
            .filter_map(|(at, line)| match line {
                Hunked::Line(kind, text) if on(*kind) => Some((at, printable(text))),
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

fn hunked(hunks: &str) -> Vec<Hunked<'_>> {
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
                Hunked::Header { old: number('-').unwrap_or(0), new: number('+').unwrap_or(0), text: line }
            }
            // Each mark Git starts a line with is one byte.
            Some(b'+') => Hunked::Line(Kind::Added, &line[1..]),
            Some(b'-') => Hunked::Line(Kind::Removed, &line[1..]),
            Some(b' ') => Hunked::Line(Kind::Context, &line[1..]),
            Some(b'\\') => Hunked::Line(Kind::Note, line),
            // A line Git would not write, shown whole.
            _ => Hunked::Line(Kind::Context, line),
        })
        .collect()
}

fn digits(hunked: &[Hunked]) -> usize {
    let (mut most, mut old, mut new) = (1, 0, 0);
    for line in hunked {
        let numbered = match line {
            Hunked::Header { old: from, new: to, .. } => {
                (old, new) = (*from, *to);
                continue;
            }
            Hunked::Line(Kind::Context, _) => (Some(&mut old), Some(&mut new)),
            Hunked::Line(Kind::Removed, _) => (Some(&mut old), None),
            Hunked::Line(Kind::Added, _) => (None, Some(&mut new)),
            Hunked::Line(Kind::Note, _) => (None, None),
        };
        for number in [numbered.0, numbered.1].into_iter().flatten() {
            most = most.max(*number);
            *number += 1;
        }
    }
    most.to_string().len()
}
