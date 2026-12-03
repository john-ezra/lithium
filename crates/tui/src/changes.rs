//! What the daemon sends is from outside, so it is cleaned once, where it enters the view: the commit, each path, and a
//! reason as one line each as they are taken, and each line of a change through [`printable`] as it is laid out in
//! rows. Only the rows that fit are given widgets, so a change of thousands of lines costs what a screenful does.

use crate::click::{Clicked, Clicks, Pointed};
use crate::fit::{broken, columns, cut_end, cut_start, one_line, printable, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::machine::ThreadAt;
use crate::window::Window;
use lithium_protocol::{Change, Contents, Cut, Diff, FileDiff, ItemId, Since};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use opentui::widget::DiffColors;

pub const SIDE_BY_SIDE_LEAST: u16 = 80;

#[derive(Debug, PartialEq, Eq)]
pub enum Asked {
    Back,
    Read,
}

enum State {
    Reading,
    Read(Diff),
    Refused(String),
}

pub struct Changes {
    pub view: View,
    bar: View,
    title: Text,
    status: Text,
    notes: Text,
    files: View,
    rule: Text,
    rows: View,
    keys: Text,
    pub named: KeysLine,
    thread: Option<ThreadAt>,
    /// By the item that opened each, the oldest first.
    turns: Vec<ItemId>,
    turn: Option<ItemId>,
    state: State,
    asked: u64,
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

struct Parts {
    listed: usize,
    rule: bool,
    change: usize,
}

struct Laid {
    file: usize,
    width: u16,
    side_by_side: bool,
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
        text: String,
    },
    Pair(Option<Half>, Option<Half>),
}

struct Half {
    number: Option<Number>,
    kind: Kind,
    text: String,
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

impl Changes {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").bold().wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let bar = View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).child(&title).child(&status);
        let notes = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let files = View::new(app).column().overflow(Overflow::Hidden);
        let rule = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().grow(1.0).overflow(Overflow::Hidden);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let view = View::new(app)
            .column()
            .grow(1.0)
            .child(&bar)
            .child(&notes)
            .child(&files)
            .child(&rule)
            .child(&rows)
            .child(&keys);
        view.visible(false);
        named.clicked_in(&keys);
        let (change, listed) = (Window::over(clicks, &view), Window::over(clicks, &files));
        Self {
            view,
            bar,
            title,
            status,
            notes,
            files,
            rule,
            rows,
            keys,
            named,
            thread: None,
            turns: Vec::new(),
            turn: None,
            state: State::Reading,
            asked: 0,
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

    /// Returns the request's number, and the turn chosen if it is still in the thread.
    pub fn reading(&mut self, thread: ThreadAt, turns: Vec<ItemId>) -> (u64, Option<ItemId>) {
        if self.thread == Some(thread) {
            if let State::Read(_) = &self.state {
                self.keep = self.sent.get(self.chosen).cloned();
            }
        } else {
            (self.chosen, self.keep, self.turn) = (0, None, None);
            self.to_first();
        }
        self.turn = self.turn.filter(|turn| turns.contains(turn));
        self.turns = turns;
        self.thread = Some(thread);
        self.state = State::Reading;
        self.laid = None;
        self.asked += 1;
        (self.asked, self.turn)
    }

    /// Returns whether it was taken: only the latest request's first answer is.
    pub fn answered(&mut self, app: &App, request: u64, said: Result<&Diff, &str>) -> bool {
        if request != self.asked || !matches!(self.state, State::Reading) {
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

    pub fn key(&mut self, app: &App, key: &KeyEvent, back: bool) -> Option<Asked> {
        if key.matches("escape") || back {
            return Some(Asked::Back);
        }
        if key.matches("r") {
            return Some(Asked::Read);
        }
        if key.matches("left") || key.matches("right") {
            let at = self.turn.and_then(|turn| self.turns.iter().position(|opened| *opened == turn));
            let chosen = match (key.matches("left"), at) {
                (true, None) => self.turns.last().copied(),
                (true, Some(at)) => Some(self.turns[at.saturating_sub(1)]),
                (false, Some(at)) => self.turns.get(at + 1).copied(),
                (false, None) => None,
            };
            if chosen == self.turn {
                return None;
            }
            (self.turn, self.chosen, self.keep) = (chosen, 0, None);
            self.to_first();
            return Some(Asked::Read);
        }
        // Too narrow for two sides, s would change nothing, so it keeps what was chosen for a wider terminal.
        if key.matches("s") {
            if self.room.width() >= SIDE_BY_SIDE_LEAST {
                self.side_by_side = !self.side_by_side;
                self.change.to_first();
            }
            return None;
        }
        let files = self.files_read();
        let step = |chosen: usize, by: isize| chosen.saturating_add_signed(by).min(files.saturating_sub(1));
        if key.matches("tab") {
            self.chosen = step(self.chosen, 1);
            self.change.to_first();
            return None;
        }
        if key.matches("shift+tab") {
            self.chosen = step(self.chosen, -1);
            self.change.to_first();
            return None;
        }
        let page = isize::try_from(self.parts(app).change).unwrap_or(1).max(1);
        let by = match () {
            () if key.matches("up") => -1,
            () if key.matches("down") => 1,
            () if key.matches("pageup") => -page,
            () if key.matches("pagedown") => page,
            () if key.matches("home") => isize::MIN,
            () if key.matches("end") => isize::MAX,
            () => return None,
        };
        self.change.scroll(by);
        None
    }

    pub fn point(&mut self, row: Clicked) -> Option<Pointed> {
        self.chosen = self.listed.pointed(row)?;
        self.change.to_first();
        Some(Pointed::Marked)
    }

    fn to_first(&self) {
        self.change.to_first();
        self.listed.to_first();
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

    fn key_names(&mut self, app: &App, reachable: bool, [threads, terminal, panes]: &[Option<Hint>; 3]) -> Vec<Hint> {
        let (width, files, parts) = (self.room.width(), self.files_read(), self.parts(app));
        let scrolls = parts.change > 0 && self.chosen_rows(app) > parts.change;
        let other_way = if self.side_by_side { Hint::own("s", "one column") } else { Hint::own("s", "side by side") };
        let keys = [
            Some(Hint::own("esc", "close")),
            (files > 1).then_some(Hint::own("tab", "file")),
            (files > 0 && width >= SIDE_BY_SIDE_LEAST).then_some(other_way),
            (!self.turns.is_empty()).then_some(Hint::own("←→", "turn")),
            scrolls.then_some(Hint::own("↑↓", "scroll")),
            reachable.then_some(Hint::own("r", "read again")),
            threads.clone(),
            Some(Hint::own("ctrl+c", "quit")),
            terminal.clone().filter(|_| reachable),
            panes.clone(),
        ];
        keys.into_iter().flatten().collect()
    }

    pub fn draw(&mut self, app: &App, down: Option<&str>, reachable: bool, lit: bool, others: [Option<Hint>; 3]) {
        let theme = app.theme();
        let (fill, words) = if lit { (theme.highlight_bg, theme.highlight_fg) } else { (theme.surface, theme.muted) };
        self.bar.bg(fill);
        self.title.fg(words);
        self.status.fg(words);
        self.notes.fg(theme.warning);
        self.rule.fg(theme.border);
        self.keys.fg(theme.muted);
        let (width, _) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let (title, status) = match &self.state {
            State::Reading => ("Changes".to_owned(), "reading".to_owned()),
            State::Refused(_) => ("Changes".to_owned(), String::new()),
            State::Read(diff) => {
                let title = match &diff.since {
                    Since::Started(commit) => format!("Changes since the thread started, at {commit}"),
                    Since::Now(commit) => format!("Changes since {commit}"),
                    Since::Turn(turn) => format!("Changes in {}", self.turn_name(*turn)),
                };
                let files = match diff.files.len() {
                    1 => "1 file".to_owned(),
                    files => format!("{files} files"),
                };
                (title, files)
            }
        };
        let status = down.map_or(status, str::to_owned);
        let status = cut_end(app, &status, inside);
        let room = inside.saturating_sub(columns(app, &status) + usize::from(!status.is_empty()));
        self.title.set_text(cut_end(app, &title, room));
        self.status.set_text(status);
        let notes = self.notes(app, width);
        self.notes
            .set_text(notes.join("\n"))
            .height(u16::try_from(notes.len()).unwrap_or(0))
            .visible(!notes.is_empty());
        // The keys name scrolling only where the change scrolls, which depends on the rows the keys leave it, so they
        // are named again if their rows changed.
        let rows = self.keys_rows();
        let keys = self.key_names(app, reachable, &others);
        self.keys.set_text(self.named.row(app, keys, usize::from(width)));
        if self.keys_rows() != rows {
            let keys = self.key_names(app, reachable, &others);
            self.keys.set_text(self.named.row(app, keys, usize::from(width)));
        }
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

    fn turn_name(&self, turn: ItemId) -> String {
        match self.turns.iter().position(|opened| *opened == turn) {
            Some(at) if at + 1 == self.turns.len() => "the latest turn".to_owned(),
            Some(at) => format!("turn {}", at + 1),
            None => "a turn".to_owned(),
        }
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
        let fresh = self
            .laid
            .as_ref()
            .is_some_and(|laid| (laid.file, laid.width, laid.side_by_side) == (self.chosen, width, side_by_side));
        if !fresh {
            self.laid = Some(lay_out(app, file, self.chosen, width, side_by_side));
        }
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
                let spans: Vec<Span<'static>> = vec![
                    gutter.fg(colors.line_number),
                    sign(*kind, old.is_some() || new.is_some(), colors),
                    text_span(text, *kind, theme),
                ];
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
            let spans: Vec<Span<'static>> = vec![
                shown.fg(colors.line_number),
                sign(*kind, number.is_some(), colors),
                text_span(text, *kind, &theme),
            ];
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

fn text_span(text: &str, kind: Kind, theme: &Theme) -> Span<'static> {
    match kind {
        Kind::Note => text.to_owned().fg(theme.muted),
        _ => text.to_owned().into(),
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

fn lay_out(app: &App, file: &FileDiff, number: usize, width: u16, side_by_side: bool) -> Laid {
    let inside = usize::from(width).saturating_sub(2);
    let laid = |digits, rows| Laid { file: number, width, side_by_side, digits, rows };
    if let Some(said) = said(file) {
        let rows = wrapped(app, &said, inside).into_iter().map(|line| Row::Whole(line, Tone::Said)).collect();
        return laid(1, rows);
    }
    let Contents::Hunks(hunks) = &file.contents else { unreachable!("only hunks have nothing said of them") };
    let hunked = hunked(hunks);
    let digits = digits(&hunked);
    let mut rows = Vec::new();
    if side_by_side {
        let (left, right) = halves(width);
        // The number, a space, the sign, and a space.
        let text = |side: usize| side.saturating_sub(digits + 3);
        pair_rows(app, &hunked, inside, (text(left), text(right)), &mut rows);
    } else {
        // Two numbers, a space after each, the sign, and a space.
        let room = inside.saturating_sub(2 * digits + 4);
        let (mut old, mut new) = (0, 0);
        for line in &hunked {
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
                    for (piece, text) in broken(app, &printable(text), room).into_iter().enumerate() {
                        let (old, new) = if piece == 0 { numbers } else { (None, None) };
                        rows.push(Row::Line { old, new, kind: *kind, text });
                    }
                }
            }
        }
    }
    laid(digits, rows)
}

#[derive(Clone, Copy)]
struct Side<'a> {
    number: Option<Number>,
    kind: Kind,
    text: &'a str,
}

fn pair_rows(app: &App, hunked: &[Hunked], inside: usize, room: (usize, usize), rows: &mut Vec<Row>) {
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
    for line in hunked {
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
                removed.push(Side { number: Some(old), kind: Kind::Removed, text });
                old += 1;
            }
            Hunked::Line(Kind::Added, text) => {
                added.push(Side { number: Some(new), kind: Kind::Added, text });
                new += 1;
            }
            // Belongs to the line before it: on its side, or on both after a line on both.
            Hunked::Line(Kind::Note, text) => {
                let note = Side { number: None, kind: Kind::Note, text };
                match (removed.is_empty(), added.is_empty()) {
                    (_, false) => added.push(note),
                    (false, true) => removed.push(note),
                    (true, true) => pair(app, Some(note), Some(note), room, rows),
                }
            }
            Hunked::Line(Kind::Context, text) => {
                flush(&mut removed, &mut added, rows);
                let side = |number| Some(Side { number: Some(number), kind: Kind::Context, text });
                pair(app, side(old), side(new), room, rows);
                old += 1;
                new += 1;
            }
        }
    }
    flush(&mut removed, &mut added, rows);
}

fn pair(app: &App, left: Option<Side>, right: Option<Side>, room: (usize, usize), rows: &mut Vec<Row>) {
    let pieces = |side: Option<Side>, room: usize| -> Vec<Half> {
        let Some(Side { number, kind, text }) = side else { return Vec::new() };
        let pieces = broken(app, &printable(text), room).into_iter().enumerate();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use lithium_protocol::{ClientMessage, DaemonMessage, Lines, ThreadId};
    use opentui::testing::TestApp;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn file(path: &str, change: Change, lines: Option<(u64, u64)>, contents: Contents) -> FileDiff {
        let lines = lines.map(|(added, removed)| Lines { added, removed });
        FileDiff { path: path.to_owned(), from: None, change, lines, contents }
    }

    fn hunks(text: &str) -> Contents {
        Contents::Hunks(text.to_owned())
    }

    const LIB: &str = "@@ -1,4 +1,5 @@\n use std::io;\n-fn main() {}\n+fn main() {\n+    run();\n+}\n \n fn run() {}\n";

    fn changed() -> Diff {
        Diff {
            since: Since::Started("abc1234".to_owned()),
            files: vec![
                file("crates/daemon/src/lib.rs", Change::Modified, Some((3, 1)), hunks(LIB)),
                file("notes.txt", Change::Untracked, Some((2, 0)), hunks("@@ -0,0 +1,2 @@\n+one\n+two\n")),
                file("logo.png", Change::Added, None, Contents::Binary),
            ],
            cut: vec![],
        }
    }

    fn shown(width: u16, height: u16, said: Result<Diff, &str>) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = showing(width, height, earlier());
        app.press("ctrl+o");
        answer(&app, &sent, said);
        (app, sent)
    }

    fn asked(sent: &RefCell<Vec<ClientMessage>>) -> u64 {
        let request = sent.borrow().iter().rev().find_map(|message| match message {
            ClientMessage::Diff { request, .. } => Some(*request),
            _ => None,
        });
        request.expect("the changes were asked for")
    }

    fn answer(app: &TestApp, sent: &RefCell<Vec<ClientMessage>>, said: Result<Diff, &str>) -> String {
        answer_to(app, asked(sent), said)
    }

    fn answer_to(app: &TestApp, request: u64, said: Result<Diff, &str>) -> String {
        let answer = match said {
            Ok(diff) => DaemonMessage::Diff { thread: THREAD, request, diff },
            Err(reason) => DaemonMessage::NoDiff { thread: THREAD, request, reason: reason.to_owned() },
        };
        app.proxy().send(answer).unwrap();
        settled(app)
    }

    #[test]
    fn ctrl_o_asks_for_the_threads_changes_and_closing_them_keeps_what_was_typed() {
        let (app, sent) = showing(COVERED, 24, earlier());
        app.type_text("Half typed");
        settled(&app);
        app.press("ctrl+o");
        answer(&app, &sent, Ok(changed()));
        app.press("escape");
        let back = settled(&app);
        app.press("ctrl+o");
        app.press("ctrl+o");
        let again = settled(&app);

        let asked: Vec<ThreadId> = sent
            .borrow()
            .iter()
            .filter_map(|message| match message {
                ClientMessage::Diff { thread, .. } => Some(*thread),
                _ => None,
            })
            .collect();
        assert_eq!(asked, [THREAD, THREAD]);
        assert!(back.contains("Earlier answer") && back.contains("Half typed"), "{back}");
        assert!(again.contains("Earlier answer") && again.contains("Half typed"), "{again}");
    }

    #[test]
    fn a_line_shows_cleaned_and_a_long_line_goes_on_in_the_rows_after_it() {
        let long = "#".repeat(150);
        let hunk = format!("@@ -1 +1,2 @@\n-\x1b[31mred\x1b[0m\tend\n+{long}\n+\x1b]0;title\x07after\n");
        let diff = Diff {
            since: Since::Started("abc1234".to_owned()),
            files: vec![file("a.txt", Change::Modified, Some((2, 1)), hunks(&hunk))],
            cut: vec![],
        };
        let (app, _) = shown(COVERED, 24, Ok(diff));
        let frame = settled(&app);

        assert!(frame.contains("red") && frame.contains("end") && frame.contains("after"), "{frame}");
        assert!(!frame.contains('\x1b') && !frame.contains('\t') && !frame.contains("title"), "{frame}");
        assert_eq!(frame.matches('#').count(), 150, "{frame}");
    }

    #[test]
    fn the_view_says_what_it_cannot_show_and_why() {
        let nothing = Diff { since: Since::Started("abc1234".to_owned()), files: vec![], cut: vec![] };
        let (app, _) = shown(COVERED, 24, Ok(nothing));
        let unchanged = settled(&app);
        let (app, _) = shown(COVERED, 24, Err("not a git repository"));
        let refused = settled(&app);
        let mut cut = changed();
        cut.since = Since::Now("def5678".to_owned());
        cut.files[2].contents = Contents::Unread;
        cut.cut = vec![Cut::Long { bytes: 4 * 1024 * 1024, every_file: true }, Cut::Untracked { listed: 1000 }];
        let (app, _) = shown(COVERED, 24, Ok(cut));
        let noted = settled(&app);

        assert!(unchanged.contains("Nothing has changed"), "{unchanged}");
        assert!(refused.contains("not a git repository"), "{refused}");
        for said in ["no record of the commit it started at", "longer than the 4 MiB", "Only the first 1000 files"] {
            assert!(noted.contains(said), "{said:?} is not said:\n{noted}");
        }
    }

    #[test]
    fn a_note_that_says_the_changes_are_not_all_shown_keeps_a_line_on_any_page() {
        let mut cut = changed();
        cut.since = Since::Now("def5678".to_owned());
        cut.cut = vec![Cut::Long { bytes: 4 * 1024 * 1024, every_file: true }, Cut::Untracked { listed: 1000 }];
        let (app, _) = shown(60, 9, Ok(cut));
        let short = settled(&app);

        for opening in ["This thread has no record", "The changes are longer", "Only the first 1000 files"] {
            assert!(short.contains(opening), "{opening:?} is not said:\n{short}");
        }
    }

    #[test]
    fn only_the_answer_to_the_latest_request_shows() {
        let (app, sent) = showing(COVERED, 24, earlier());
        app.press("ctrl+o");
        let first = asked(&sent);
        app.press("r");
        let mut older = changed();
        older.files.truncate(1);
        let after_older = answer_to(&app, first, Ok(older));
        let after_newer = answer(&app, &sent, Ok(changed()));
        let late = answer_to(&app, first, Err("Git cannot tell what changed"));

        assert!(!after_older.contains("lib.rs"), "the answer to an older request showed:\n{after_older}");
        assert!(after_newer.contains("logo.png"), "{after_newer}");
        assert_eq!(late, after_newer);
    }

    #[test]
    fn the_file_chosen_stays_chosen_by_its_path_when_the_changes_are_read_again() {
        let (app, sent) = shown(COVERED, 24, Ok(changed()));
        app.press("tab");
        app.press("r");
        let mut more = changed();
        more.files.insert(0, file("a-new-file.txt", Change::Untracked, Some((1, 0)), hunks("@@ -0,0 +1 @@\n+new\n")));
        let again = answer(&app, &sent, Ok(more));
        app.press("r");
        let mut fewer = changed();
        fewer.files.remove(1);
        let gone = answer(&app, &sent, Ok(fewer));

        assert!(again.contains("› ? notes.txt"), "{again}");
        assert!(gone.contains("› A logo.png"), "{gone}");
    }

    #[test]
    fn an_answer_the_link_lost_says_so_and_r_reads_again_once_it_is_back() {
        let (app, sent) = showing(COVERED, 24, earlier());
        app.press("ctrl+o");
        settled(&app);
        app.proxy().send(crate::link::Disconnected { retrying: true, ..dropped() }).unwrap();
        let lost = settled(&app);
        app.press("r");
        let sent_while_down = sent.borrow().len();
        app.proxy().send(crate::link::Reconnected).unwrap();
        app.proxy().send(DaemonMessage::Opened { thread: earlier() }).unwrap();
        settled(&app);
        app.press("r");

        assert!(lost.contains("dropped before it answered"), "{lost}");
        assert_eq!(sent_while_down, 1);
        assert!(matches!(sent.borrow().last(), Some(ClientMessage::Diff { thread: THREAD, .. })));
    }

    fn five_thousand_lines(files: usize) -> Diff {
        let each = 5000 / files / 2;
        let files = (0..files)
            .map(|number| {
                let mut hunk = format!("@@ -1,{0} +1,{0} @@ fn measured() {{\n", 10 + each);
                for line in 0..10 {
                    hunk += &format!(" let kept_{line} = compute(kept_{line}, \"a line that stays as it was\");\n");
                }
                for line in 0..each {
                    hunk += &format!("-    let value_{line} = old_function(argument_{line}, \"what was there\");\n");
                }
                for line in 0..each {
                    hunk += &format!("+    let value_{line} = new_function(argument_{line}, \"what is there now\");\n");
                }
                let (path, lines) =
                    (format!("crates/measured/src/file_{number:02}.rs"), Some((each as u64, each as u64)));
                file(&path, Change::Modified, lines, hunks(&hunk))
            })
            .collect();
        Diff { since: Since::Started("abc1234".to_owned()), files, cut: vec![] }
    }

    /// `bin/measure` runs it, in release.
    #[test]
    #[ignore = "a measurement, which bin/measure runs"]
    fn measure_the_time_to_show_and_scroll_the_changes() {
        for files in [50, 1] {
            measure_changes(files);
        }
    }

    fn measure_changes(files: usize) {
        use std::time::{Duration, Instant};
        let (app, sent) = showing(COVERED, 40, earlier());
        let diff = five_thousand_lines(files);
        let line = lithium_protocol::encode(&DaemonMessage::Diff { thread: THREAD, request: 0, diff });
        let line = String::from_utf8(line).unwrap();
        let timed = |act: &dyn Fn()| {
            let start = Instant::now();
            act();
            settled(&app);
            start.elapsed()
        };
        let report = |what: &str, mut times: Vec<Duration>| {
            times.sort();
            let median = times[times.len() / 2];
            let worst = times[times.len() - 1];
            println!("  {what:<40} {:>4} times, median {median:>10.2?}, worst {worst:>10.2?}", times.len());
        };
        let mut opening = Vec::new();
        for _ in 0..20 {
            opening.push(timed(&|| {
                app.press("ctrl+o");
                let mut message: DaemonMessage = lithium_protocol::decode(line.trim_end()).unwrap();
                if let DaemonMessage::Diff { request, .. } = &mut message {
                    *request = asked(&sent);
                }
                app.proxy().send(message).unwrap();
            }));
            app.press("escape");
            settled(&app);
        }
        app.press("ctrl+o");
        app.proxy().send(lithium_protocol::decode::<DaemonMessage>(line.trim_end()).unwrap()).unwrap();
        settled(&app);
        let across = if files == 1 { "in one file".to_owned() } else { format!("across {files} files") };
        println!("The interface, for 5,000 lines changed {across}, an answer of {} bytes:", line.len());
        report("ctrl+o to the first screen", opening);
        for (what, key, times) in [
            ("down, a row", "down", 200),
            ("page down", "pagedown", 50),
            ("up, a row", "up", 200),
            ("end, the last row", "end", 20),
            ("tab, the next file", "tab", files - 1),
            ("shift+tab, the file before", "shift+tab", files - 1),
            ("s, side by side or one column", "s", 20),
        ] {
            if times > 0 {
                report(what, (0..times).map(|_| timed(&|| app.press(key))).collect());
            }
        }
    }
}
