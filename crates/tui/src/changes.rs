//! What has changed in a thread's folder, which ctrl+o shows in the thread's place: since when, the files that changed
//! with how many lines each gained and lost, and the change of the file chosen, in one column or side by side.
//!
//! The daemon reads what changed when asked, and the view shows that until it is asked again. What the daemon sends is
//! from outside, so it is cleaned where it enters the view, once, and the view's own words are built only of what is
//! clean: the commit, each path, and a reason as one line each, as they are taken, and each line of a change, from
//! the folder, as [`printable`] leaves it, broken to fit, its every space kept, as it is laid out in rows. Only the
//! rows that fit are given widgets, so a change of thousands of lines costs what a screenful does.

use crate::fit::{broken, columns, cut_end, cut_start, fitted, one_line, printable, shown_reason, wrapped};
use nullcode_protocol::{Change, Contents, Cut, Diff, FileDiff, Since, ThreadId};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use opentui::widget::DiffColors;

/// The fewest columns a terminal needs for a change to show side by side: two halves of an 80-column terminal's
/// gutters and code each, of at least 36 columns of code.
pub const SIDE_BY_SIDE_LEAST: u16 = 80;

/// What the screen is to do for a key in the view.
#[derive(Debug, PartialEq, Eq)]
pub enum Asked {
    /// Go back to the thread.
    Back,
    /// Show the list of threads.
    Threads,
    /// Show the thread's terminal.
    Terminal,
    /// Ask the daemon what changed in the thread's folder again.
    Read,
}

/// What the view knows of the changes of the thread it shows them for.
enum State {
    Reading,
    Read(Diff),
    /// Why there are none to show, in the interface's words, the daemon's after them.
    Refused(String),
}

pub struct Changes {
    pub view: View,
    title: Text,
    status: Text,
    notes: Text,
    files: View,
    rule: Text,
    rows: View,
    keys: Text,
    /// The thread whose changes show, and what is known of them.
    thread: Option<ThreadId>,
    state: State,
    /// The number of the latest request for them, the only one whose answer is taken.
    asked: u64,
    /// The path of the file chosen as they are read again, which stays chosen if it is among them, as the daemon
    /// sent it, since two paths may show alike.
    keep: Option<String>,
    /// The paths of the files read, as the daemon sent them, in their order.
    sent: Vec<String>,
    /// The file chosen, and the first of its rows shown.
    chosen: usize,
    top: usize,
    /// The first of the files shown in their list.
    files_top: usize,
    side_by_side: bool,
    /// The rows of the file chosen, as last laid out, for the width and the way they were laid out for.
    laid: Option<Laid>,
    theme: Theme,
    colors: DiffColors,
}

/// How many rows of the page each part of the view gets, but the bar, the notes, and the keys.
struct Room {
    listed: usize,
    rule: bool,
    change: usize,
}

/// The rows of one file's change, laid out for a width, in one column or side by side.
struct Laid {
    file: usize,
    width: u16,
    side_by_side: bool,
    digits: usize,
    rows: Vec<Row>,
}

/// A line's number in a file, as a hunk counts it: from its header's, read as no more than `u32::MAX`, one more for each
/// line after it, of which a hunk holds fewer than a `usize` counts, so that no count overflows.
type Number = u64;

/// A row of a file's change as it shows.
enum Row {
    /// A hunk's opening line, or what is said of a change that does not show.
    Whole(String, Tone),
    /// One piece of a line in one column, with the lines it is in the file before and after, on its first piece.
    Line { old: Option<Number>, new: Option<Number>, kind: Kind, text: String },
    /// Side by side: what was on the left, and what is on the right.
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
    /// A line Git adds of the one before it, that it has no line break at its end.
    Note,
}

#[derive(Clone, Copy)]
enum Tone {
    Hunk,
    Said,
}

/// A line of a file's hunks, as Git writes it.
enum Hunked<'a> {
    Header { old: Number, new: Number, text: &'a str },
    Line(Kind, &'a str),
}

impl Changes {
    /// A view of no changes, hidden.
    pub fn new(app: &App) -> Self {
        let theme = app.theme();
        let title = Text::new(app, "").fg(theme.highlight_fg).bold().wrap(WrapMode::None);
        let status = Text::new(app, "").fg(theme.highlight_fg).wrap(WrapMode::None);
        let bar = View::new(app)
            .row()
            .justify(Justify::SpaceBetween)
            .padding_x(1)
            .bg(theme.highlight_bg)
            .child(&title)
            .child(&status);
        let notes = Text::new(app, "").fg(theme.warning).padding_x(1).wrap(WrapMode::None).visible(false);
        let files = View::new(app).column().overflow(Overflow::Hidden);
        let rule = Text::new(app, "").fg(theme.border).wrap(WrapMode::None);
        let rows = View::new(app).column().grow(1.0).overflow(Overflow::Hidden);
        let keys = Text::new(app, "").fg(theme.muted).wrap(WrapMode::None);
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
        let colors = DiffColors::from_theme(&theme);
        Self {
            view,
            title,
            status,
            notes,
            files,
            rule,
            rows,
            keys,
            thread: None,
            state: State::Reading,
            asked: 0,
            keep: None,
            sent: Vec::new(),
            chosen: 0,
            top: 0,
            files_top: 0,
            side_by_side: false,
            laid: None,
            theme,
            colors,
        }
    }

    /// Shows the changes of `thread` as being read, from the first file once they are, unless they are its again,
    /// and gives the number of the request that reads them, the one answer to which is taken.
    pub fn reading(&mut self, thread: ThreadId) -> u64 {
        if self.thread == Some(thread) {
            if let State::Read(_) = &self.state {
                self.keep = self.sent.get(self.chosen).cloned();
            }
        } else {
            (self.chosen, self.top, self.files_top, self.keep) = (0, 0, 0, None);
        }
        self.thread = Some(thread);
        self.state = State::Reading;
        self.laid = None;
        self.asked += 1;
        self.asked
    }

    /// Takes what the daemon said of the changes for the request numbered `request`, if it is the latest and not yet
    /// answered, and says whether it is. The file chosen stays chosen, if it is still among them, and else the one now
    /// in its row.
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

    /// Takes it that the daemon will not answer what is being read, for `why`.
    pub fn unanswered(&mut self, app: &App, why: &str) {
        if matches!(self.state, State::Reading) {
            self.state = refused(app, why);
        }
    }

    /// Acts on `key`, and says what the screen is to do for it, if anything.
    pub fn key(&mut self, app: &App, key: &KeyEvent) -> Option<Asked> {
        if key.matches("escape") || key.matches("ctrl+o") {
            return Some(Asked::Back);
        }
        if key.matches("ctrl+t") {
            return Some(Asked::Threads);
        }
        if key.matches("ctrl+]") {
            return Some(Asked::Terminal);
        }
        if key.matches("r") {
            return Some(Asked::Read);
        }
        // Too narrow for two sides, s would change nothing, so it keeps what was chosen for a wider terminal.
        if key.matches("s") {
            if app.size().0 >= SIDE_BY_SIDE_LEAST {
                self.side_by_side = !self.side_by_side;
                self.top = 0;
            }
            return None;
        }
        let files = self.files_read();
        let step = |chosen: usize, by: isize| chosen.saturating_add_signed(by).min(files.saturating_sub(1));
        if key.matches("tab") {
            (self.chosen, self.top) = (step(self.chosen, 1), 0);
            return None;
        }
        if key.matches("shift+tab") {
            (self.chosen, self.top) = (step(self.chosen, -1), 0);
            return None;
        }
        let page = isize::try_from(self.room(app).change).unwrap_or(1).max(1);
        let by = match () {
            () if key.matches("up") => -1,
            () if key.matches("down") => 1,
            () if key.matches("pageup") => -page,
            () if key.matches("pagedown") => page,
            () if key.matches("home") => isize::MIN,
            () if key.matches("end") => isize::MAX,
            () => return None,
        };
        self.top = self.top.saturating_add_signed(by);
        None
    }

    /// How the page's rows go, but the bar's, the notes', and the keys': to the list of files, a third of them at
    /// most but always the file chosen, then the rule, then the change of the file chosen; or, with no row left for
    /// the change, all to the list, with no rule above nothing.
    fn room(&self, app: &App) -> Room {
        let (width, height) = app.size();
        let notes = self.notes(app, width).len();
        let files = self.files_read();
        let rest = usize::from(height).saturating_sub(2 + notes);
        if files == 0 {
            return Room { listed: 0, rule: false, change: rest };
        }
        let listed = files.min((rest.saturating_sub(1) / 3).max(1)).min(rest);
        match rest - listed {
            left if left >= 2 => Room { listed, rule: true, change: left - 1 },
            _ => Room { listed: files.min(rest), rule: false, change: 0 },
        }
    }

    /// How many files the changes hold, none until they are read.
    fn files_read(&self) -> usize {
        match &self.state {
            State::Read(diff) => diff.files.len(),
            _ => 0,
        }
    }

    /// Whether the change of a file shows side by side: if asked, and the terminal is wide enough.
    fn shows_side_by_side(&self, width: u16) -> bool {
        self.side_by_side && width >= SIDE_BY_SIDE_LEAST
    }

    /// What the view says under its bar, in lines of the page's width: that the changes are from the commit the
    /// folder is at now, each bound that cut them, and that a terminal too narrow shows one column. A page too short
    /// for them all whole keeps a line, cut to fit, of each that says the changes shown are not all of them, and
    /// nothing of the others, so that the change gives way before they do; and one too short even for those, as many
    /// as leave a row for the bar and one for the keys.
    fn notes(&self, app: &App, width: u16) -> Vec<String> {
        // Each that says the changes shown are not all of them.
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
                    Cut::Late { seconds } => format!(
                        "The files Git does not track could not be read within {seconds} seconds, so they show no lines."
                    ),
                    Cut::Failed => {
                        "The daemon could not read the files Git does not track, so they show no lines.".to_owned()
                    }
                });
            }
        }
        let narrow = (self.side_by_side && width < SIDE_BY_SIDE_LEAST)
            .then(|| format!("Side by side needs {SIDE_BY_SIDE_LEAST} columns, so this shows one column."));
        let room = usize::from(width).saturating_sub(2);
        let lines: Vec<String> = partial.iter().chain(&narrow).flat_map(|note| wrapped(app, note, room)).collect();
        // No more than leaves the change some rows.
        let most = usize::from(app.size().1).saturating_sub(6) / 2;
        if lines.len() <= most {
            return lines;
        }
        let fits = usize::from(app.size().1).saturating_sub(2);
        partial.iter().take(fits).map(|note| cut_end(app, note, room)).collect()
    }

    /// Draws the view as it stands, with the word for the link to the daemon while it is `down`, and the keys that
    /// read the changes again and show the thread's terminal only while the daemon is `reachable`.
    pub fn draw(&mut self, app: &App, down: Option<&str>, reachable: bool) {
        let (width, _) = app.size();
        let inside = usize::from(width).saturating_sub(2);
        let (title, status) = match &self.state {
            State::Reading => ("Changes".to_owned(), "reading".to_owned()),
            State::Refused(_) => ("Changes".to_owned(), String::new()),
            State::Read(diff) => {
                let title = match &diff.since {
                    Since::Started(commit) => format!("Changes since the thread started, at {commit}"),
                    Since::Now(commit) => format!("Changes since {commit}"),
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
        let files = self.files_read();
        let room = self.room(app);
        let scrolls = room.change > 0 && self.chosen_rows(app) > room.change;
        let other_way = if self.side_by_side { "s one column" } else { "s side by side" };
        let keys = [
            Some("esc back"),
            (files > 1).then_some("tab file"),
            (files > 0 && width >= SIDE_BY_SIDE_LEAST).then_some(other_way),
            scrolls.then_some("↑↓ scroll"),
            reachable.then_some("r read again"),
            Some("ctrl+t threads"),
            Some("ctrl+c quit"),
            reachable.then_some("ctrl+] terminal"),
        ];
        let keys: Vec<&str> = keys.into_iter().flatten().collect();
        self.keys.set_text(fitted(app, &keys, usize::from(width)));
        self.files.clear();
        self.rows.clear();
        let said = match &self.state {
            State::Reading => Some(("Reading the changes…".to_owned(), self.theme.muted)),
            State::Refused(why) => Some((why.clone(), self.theme.error)),
            State::Read(diff) if diff.files.is_empty() => {
                let since = match diff.since {
                    Since::Started(_) => "since the thread started",
                    Since::Now(_) => "since that commit",
                };
                Some((format!("Nothing has changed {since}."), self.theme.muted))
            }
            State::Read(_) => None,
        };
        if let Some((said, color)) = said {
            self.rule.visible(false);
            self.files.height(0);
            for line in wrapped(app, &said, inside).into_iter().take(room.change) {
                self.rows.add(&Text::new(app, line).fg(color).padding_x(1).wrap(WrapMode::None));
            }
            return;
        }
        self.draw_files(app, room.listed);
        self.rule.visible(room.rule).set_text("─".repeat(usize::from(width)));
        self.draw_change(app, room.change);
    }

    /// Draws the list of files in `room` rows, from the one that keeps the file chosen in view.
    fn draw_files(&mut self, app: &App, room: usize) {
        let State::Read(diff) = &self.state else { return };
        let inside = usize::from(app.size().0).saturating_sub(2);
        self.files_top = self.files_top.min(self.chosen).max((self.chosen + 1).saturating_sub(room));
        self.files.height(u16::try_from(room).unwrap_or(u16::MAX));
        for (number, file) in diff.files.iter().enumerate().skip(self.files_top).take(room) {
            let chosen = number == self.chosen;
            let row = View::new(app).row().padding_x(1).overflow(Overflow::Hidden).height(1);
            if chosen {
                row.bg(self.theme.surface);
            }
            let counted = counts(file);
            // The mark, the letter and the gap after it, and a gap before the counts.
            let room = inside.saturating_sub(4 + columns(app, &counted) + usize::from(!counted.is_empty()));
            let path = cut_start(app, &path_shown(file), room);
            let mark = Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None);
            let (letter, color) = letter(file.change, &self.theme, &self.colors);
            row.add(&mark);
            row.add(&Text::new(app, format!("{letter} ")).fg(color).shrink(0.0).wrap(WrapMode::None));
            row.add(&Text::new(app, path).grow(1.0).wrap(WrapMode::None));
            if !counted.is_empty() {
                row.add(&Text::new(app, format!(" {counted}")).fg(self.theme.muted).shrink(0.0).wrap(WrapMode::None));
            }
            self.files.add(&row);
        }
    }

    /// How many rows the change of the file chosen takes, laying it out first if it has not been for this width and
    /// way; none if no file is chosen.
    fn chosen_rows(&mut self, app: &App) -> usize {
        let State::Read(diff) = &self.state else { return 0 };
        let Some(file) = diff.files.get(self.chosen) else { return 0 };
        let width = app.size().0;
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

    /// Draws the change of the file chosen in `room` rows, from the first shown, as [`Self::chosen_rows`] laid it out.
    fn draw_change(&mut self, app: &App, room: usize) {
        if self.chosen_rows(app) == 0 {
            return;
        }
        let laid = self.laid.as_ref().expect("laid out above");
        self.top = self.top.min(laid.rows.len().saturating_sub(room));
        for row in laid.rows.iter().skip(self.top).take(room) {
            self.rows.add(&self.drawn(app, laid, row));
        }
    }

    /// The widget that shows `row` of `laid`.
    fn drawn(&self, app: &App, laid: &Laid, row: &Row) -> View {
        let (theme, colors) = (&self.theme, &self.colors);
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
                let (left_width, right_width) = halves(app.size().0);
                line.add(&self.pane(app, laid, left.as_ref(), left_width));
                line.add(&Text::new(app, " │ ").fg(theme.border).shrink(0.0).wrap(WrapMode::None));
                line.add(&self.pane(app, laid, right.as_ref(), right_width));
            }
        }
        line
    }

    /// The widget that shows one side of a row side by side, `width` columns wide: `half` of a line, or nothing.
    fn pane(&self, app: &App, laid: &Laid, half: Option<&Half>, width: usize) -> View {
        let colors = &self.colors;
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
                text_span(text, *kind, &self.theme),
            ];
            pane.add(&Text::new(app, spans).wrap(WrapMode::None));
        }
        pane
    }
}

/// The columns of the left and the right side of a row side by side, on a page `width` columns wide: all inside its
/// margins but the three that part them.
fn halves(width: u16) -> (usize, usize) {
    let inside = usize::from(width).saturating_sub(5);
    (inside / 2, inside - inside / 2)
}

/// `bytes` as a size the user reads.
fn size(bytes: u64) -> String {
    match bytes {
        bytes if bytes >= 1024 * 1024 && bytes % (1024 * 1024) == 0 => format!("{} MiB", bytes / (1024 * 1024)),
        bytes if bytes >= 1024 && bytes % 1024 == 0 => format!("{} KiB", bytes / 1024),
        bytes => format!("{bytes} bytes"),
    }
}

/// How `file`'s lines changed, as its row in the list of files says it: how many it gained and lost, or that it is
/// binary; or nothing where that is not known.
fn counts(file: &FileDiff) -> String {
    match (&file.lines, &file.contents) {
        (Some(lines), _) => format!("+{} -{}", lines.added, lines.removed),
        (None, Contents::Binary) => "binary".to_owned(),
        (None, _) => String::new(),
    }
}

/// `file`'s path, after the path it had for a file Git takes as renamed or copied.
fn path_shown(file: &FileDiff) -> String {
    match &file.from {
        Some(from) => format!("{from} → {}", file.path),
        None => file.path.clone(),
    }
}

/// `diff` as the view keeps it, each piece of text in it that a sentence or a row is built of as [`one_line`] leaves
/// it: the commit and every path. The lines of each change are cleaned as each is laid out in rows of its own.
fn cleaned(app: &App, diff: &Diff) -> Diff {
    let since = match &diff.since {
        Since::Started(commit) => Since::Started(one_line(app, commit)),
        Since::Now(commit) => Since::Now(one_line(app, commit)),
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

/// That the changes cannot show, for `reason`, from outside, as [`shown_reason`] leaves it.
fn refused(app: &App, reason: &str) -> State {
    State::Refused(format!("Cannot show the changes: {}", shown_reason(app, reason)))
}

/// The letter for `change`, as Git's own short status names it, and its color.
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

/// The sign of a line of `kind`, on its first piece, or the space in its place.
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

/// What is said of a file whose change shows no lines, if its change does not show.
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

/// The rows of `file`'s change, the `number` in its list, for a page `width` columns wide, side by side if asked.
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

/// A line on one side of a change side by side, with its number on that side, if it has one.
#[derive(Clone, Copy)]
struct Side<'a> {
    number: Option<Number>,
    kind: Kind,
    text: &'a str,
}

/// The rows of `hunked` side by side, in `inside` columns, with `room` columns of text on the left and on the
/// right: each context line on both sides, each line removed on the left beside each line added in its place on the
/// right, and each line broken to fit, beside as many rows as the other side's takes.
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
            // Of the line before it, on its side, or on both after a line on both.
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

/// The rows of a `left` and a `right` line side by side, each broken to its side's `room`, the side with fewer pieces
/// left empty beside the other's.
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

/// The lines of `hunks`, as Git writes them in a unified diff.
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
            // Each mark Git starts a line with is one byte, which is all that is taken off.
            Some(b'+') => Hunked::Line(Kind::Added, &line[1..]),
            Some(b'-') => Hunked::Line(Kind::Removed, &line[1..]),
            Some(b' ') => Hunked::Line(Kind::Context, &line[1..]),
            Some(b'\\') => Hunked::Line(Kind::Note, line),
            // A line Git would not write, which shows whole.
            _ => Hunked::Line(Kind::Context, line),
        })
        .collect()
}

/// The digits of the longest line number of `hunked`, and never fewer than one.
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
    use nullcode_protocol::{ClientMessage, DaemonMessage, Lines};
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

    /// Changes of three files: one changed, one new that Git does not track, and a picture.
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

    /// A screen `width` by `height` showing [`earlier`], on which ctrl+o was pressed and the daemon answered `said`.
    fn shown(width: u16, height: u16, said: Result<Diff, &str>) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = showing(width, height, earlier());
        app.press("ctrl+o");
        answer(&app, &sent, said);
        (app, sent)
    }

    /// The number of the last request for the changes the screen sent.
    fn asked(sent: &RefCell<Vec<ClientMessage>>) -> u64 {
        let request = sent.borrow().iter().rev().find_map(|message| match message {
            ClientMessage::Diff { request, .. } => Some(*request),
            _ => None,
        });
        request.expect("the changes were asked for")
    }

    /// The daemon answering the last request for the changes with `said`.
    fn answer(app: &TestApp, sent: &RefCell<Vec<ClientMessage>>, said: Result<Diff, &str>) -> String {
        answer_to(app, asked(sent), said)
    }

    /// The daemon answering the request numbered `request` with `said`.
    fn answer_to(app: &TestApp, request: u64, said: Result<Diff, &str>) -> String {
        let answer = match said {
            Ok(diff) => DaemonMessage::Diff { thread: THREAD, request, diff },
            Err(reason) => DaemonMessage::NoDiff { thread: THREAD, request, reason: reason.to_owned() },
        };
        app.proxy().send(answer).unwrap();
        settled(app)
    }

    /// ctrl+o asks the daemon what changed and shows it in the thread's place, being read until the daemon answers;
    /// Esc, or ctrl+o again, gives the thread back as it was, with what was typed for it.
    #[test]
    fn ctrl_o_shows_what_changed_in_the_threads_place_and_esc_gives_the_thread_back() {
        let (app, sent) = showing(100, 24, earlier());
        app.type_text("Half typed");
        settled(&app);
        app.press("ctrl+o");
        let reading = settled(&app);
        let read = answer(&app, &sent, Ok(changed()));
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
        assert_eq!(rows(&reading)[..2], ["Changes reading", "Reading the changes…"], "{reading}");
        assert_eq!(rows(&read)[0], "Changes since the thread started, at abc1234 3 files", "{read}");
        assert!(back.contains("Earlier answer") && back.contains("Half typed"), "{back}");
        assert!(again.contains("Earlier answer") && again.contains("Half typed"), "{again}");
    }

    /// The changes show at 100 columns as the files that changed, with their counts, above the change of the first,
    /// in one column, each line with its numbers before and after; s shows it side by side, the lines removed beside
    /// those added in their place, and Tab chooses the next file.
    #[test]
    fn the_changes_show_in_one_column_or_side_by_side_and_tab_chooses_the_next_file() {
        let (app, _) = shown(100, 24, Ok(changed()));
        let one_column = settled(&app);
        app.press("s");
        let side_by_side = settled(&app);
        app.press("tab");
        let next = settled(&app);
        app.press("tab");
        app.press("tab");
        let last = settled(&app);

        let rule = "─".repeat(100);
        let expected = [
            "Changes since the thread started, at abc1234 3 files",
            "› M crates/daemon/src/lib.rs +3 -1",
            "? notes.txt +2 -0",
            "A logo.png binary",
            &rule,
            "@@ -1,4 +1,5 @@",
            "1 1 use std::io;",
            "2 - fn main() {}",
            "2 + fn main() {",
            "3 + run();",
            "4 + }",
            "3 5",
            "4 6 fn run() {}",
        ];
        assert_eq!(rows(&one_column)[..13], expected, "{one_column}");
        assert!(rows(&one_column).last().unwrap().starts_with("esc back · tab file · s side by side"), "{one_column}");
        let paired = [
            "@@ -1,4 +1,5 @@",
            "1 use std::io; │ 1 use std::io;",
            "2 - fn main() {} │ 2 + fn main() {",
            "│ 3 + run();",
            "│ 4 + }",
            "3 │ 5",
            "4 fn run() {} │ 6 fn run() {}",
        ];
        assert_eq!(rows(&side_by_side)[5..12], paired, "{side_by_side}");
        assert!(rows(&next).contains(&"› ? notes.txt +2 -0".to_owned()), "{next}");
        assert!(rows(&next).contains(&"│ 1 + one".to_owned()), "{next}");
        assert!(rows(&last).contains(&"A binary file, whose contents do not show.".to_owned()), "{last}");
    }

    /// Side by side chosen on a wide terminal shows as one column on one too narrow for it, which says so and offers
    /// no s, since s would change nothing there, and does nothing; widened again, the terminal shows it side by side.
    #[test]
    fn a_terminal_too_narrow_for_side_by_side_shows_one_column_says_so_and_offers_no_s() {
        let (app, _) = shown(100, 24, Ok(changed()));
        app.press("s");
        settled(&app);
        app.resize(60, 24);
        let narrow = settled(&app);
        app.press("s");
        let pressed = settled(&app);
        app.resize(100, 24);
        let wide = settled(&app);

        assert!(narrow.contains("Side by side needs 80 columns, so this shows one column."), "{narrow}");
        assert!(rows(&narrow).contains(&"2 - fn main() {}".to_owned()), "{narrow}");
        assert_eq!(rows(&narrow).last().unwrap(), "esc back · tab file · r read again · ctrl+t threads", "{narrow}");
        assert_eq!(pressed, narrow);
        assert!(!wide.contains("Side by side needs"), "{wide}");
        assert!(rows(&wide).contains(&"2 - fn main() {} │ 2 + fn main() {".to_owned()), "{wide}");
    }

    /// Every line of a change shows as a terminal would leave it, with no escape sequence reaching the terminal and a
    /// tab as spaces, and a line too long for its row goes on in the rows after it, every column of it shown once.
    #[test]
    fn a_line_shows_cleaned_and_a_long_line_goes_on_in_the_rows_after_it() {
        let long = "#".repeat(150);
        let hunk = format!("@@ -1 +1,2 @@\n-\x1b[31mred\x1b[0m\tend\n+{long}\n+\x1b]0;title\x07after\n");
        let diff = Diff {
            since: Since::Started("abc1234".to_owned()),
            files: vec![file("a.txt", Change::Modified, Some((2, 1)), hunks(&hunk))],
            cut: vec![],
        };
        let (app, _) = shown(100, 24, Ok(diff));
        let frame = settled(&app);

        let rows = rows(&frame);
        assert!(rows.contains(&"1 - red end".to_owned()), "{frame}");
        assert!(frame.contains("red    end"), "{frame}");
        assert!(!frame.contains('\x1b') && !frame.contains("title"), "{frame}");
        let pieces: Vec<&String> = rows.iter().filter(|row| row.contains('#')).collect();
        assert_eq!(pieces.len(), 2, "{frame}");
        assert!(pieces[0].starts_with("1 + #") && pieces[1].starts_with('#'), "{frame}");
        assert_eq!(pieces.iter().map(|row| row.matches('#').count()).sum::<usize>(), 150, "{frame}");
        assert!(rows.contains(&"2 + after".to_owned()), "{frame}");
    }

    /// The view says what it cannot show and why: nothing changed, the daemon's reason, a thread with no starting
    /// commit, and each bound that cut the changes.
    #[test]
    fn the_view_says_what_it_cannot_show_and_why() {
        let nothing = Diff { since: Since::Started("abc1234".to_owned()), files: vec![], cut: vec![] };
        let (app, _) = shown(100, 24, Ok(nothing));
        let unchanged = settled(&app);
        let (app, _) = shown(100, 24, Err("Git finds no repository for the thread's folder: not a git repository"));
        let refused = settled(&app);
        let mut cut = changed();
        cut.since = Since::Now("def5678".to_owned());
        cut.files[2].contents = Contents::Unread;
        cut.cut = vec![Cut::Long { bytes: 4 * 1024 * 1024, every_file: true }, Cut::Untracked { listed: 1000 }];
        let (app, _) = shown(100, 24, Ok(cut));
        let noted = settled(&app);

        assert_eq!(rows(&unchanged)[1], "Nothing has changed since the thread started.", "{unchanged}");
        let reason = "Cannot show the changes: Git finds no repository for the thread's folder: not a git repository";
        assert_eq!(rows(&refused)[1], reason, "{refused}");
        assert_eq!(rows(&noted)[0], "Changes since def5678 3 files", "{noted}");
        for said in [
            "This thread has no record of the commit it started at, so these are the changes since the commit",
            "The changes are longer than the 4 MiB the daemon reads or sends, so those it did not reach show no",
            "Only the first 1000 files Git does not track are listed.",
        ] {
            assert!(noted.contains(said), "{said:?} is not said:\n{noted}");
        }
    }

    /// A diff whose files Git does not track were not read says why: too late, or the daemon could not.
    #[test]
    fn a_diff_whose_files_git_does_not_track_were_not_read_says_why() {
        for (cut, said) in [
            (Cut::Late { seconds: 10 }, "The files Git does not track could not be read within 10 seconds, so they"),
            (Cut::Failed, "The daemon could not read the files Git does not track, so they show no lines."),
        ] {
            let mut diff = changed();
            diff.cut = vec![cut];
            let (app, _) = shown(100, 24, Ok(diff));
            let noted = settled(&app);
            assert!(noted.contains(said), "{said:?} is not said:\n{noted}");
        }
    }

    /// The view offers only the keys that do something: Tab while there is another file to choose, s while a change
    /// shows, and the arrows while the change chosen is longer than its rows; the thread's terminal, the least of
    /// them, gives way first.
    #[test]
    fn the_view_offers_only_the_keys_that_do_something() {
        let keys_at = |width: u16, said: Result<Diff, &str>| {
            let (app, _) = shown(width, 24, said);
            rows(&settled(&app)).last().unwrap().clone()
        };
        let keys = |said: Result<Diff, &str>| keys_at(120, said);
        let mut long = changed();
        let lines: String = (1..=40).map(|line| format!("+line {line}\n")).collect();
        long.files[0].contents = hunks(&format!("@@ -0,0 +1,40 @@\n{lines}"));
        let mut one = changed();
        one.files.truncate(1);
        let nothing = Diff { since: Since::Started("abc1234".to_owned()), files: vec![], cut: vec![] };

        let then = "r read again · ctrl+t threads · ctrl+c quit · ctrl+] terminal";
        assert_eq!(keys(Ok(long)), format!("esc back · tab file · s side by side · ↑↓ scroll · {then}"));
        assert_eq!(
            keys_at(100, Ok(changed())),
            "esc back · tab file · s side by side · r read again · ctrl+t threads · ctrl+c quit"
        );
        assert_eq!(keys(Ok(changed())), format!("esc back · tab file · s side by side · {then}"));
        assert_eq!(keys(Ok(one)), format!("esc back · s side by side · {then}"));
        assert_eq!(keys(Ok(nothing)), format!("esc back · {then}"));
        assert_eq!(keys(Err("Git cannot tell what changed")), format!("esc back · {then}"));
    }

    /// A note that says the changes shown are not all of them never gives way: on a page too short for every note
    /// whole, each such note keeps a line, cut to fit, and the change gives way first.
    #[test]
    fn a_note_that_says_the_changes_are_not_all_shown_keeps_a_line_on_any_page() {
        let mut cut = changed();
        cut.since = Since::Now("def5678".to_owned());
        cut.cut = vec![Cut::Long { bytes: 4 * 1024 * 1024, every_file: true }, Cut::Untracked { listed: 1000 }];
        let (app, _) = shown(60, 7, Ok(cut));
        let short = settled(&app);

        let said = rows(&short);
        for opening in ["This thread has no record", "The changes are longer", "Only the first 1000 files"] {
            assert!(said.iter().any(|row| row.starts_with(opening)), "{opening:?} is not said:\n{short}");
        }
    }

    /// On a page of five rows, with three notes and files, the bar, the notes, and the keys show, and the list of
    /// files, the rule, and the change give way, in that order from the last.
    #[test]
    fn on_a_page_of_five_rows_the_notes_and_the_keys_show_and_the_rest_gives_way() {
        let mut cut = changed();
        cut.since = Since::Now("def5678".to_owned());
        cut.cut = vec![Cut::Long { bytes: 4 * 1024 * 1024, every_file: true }, Cut::Untracked { listed: 1000 }];
        let (app, _) = shown(60, 5, Ok(cut));
        let short = settled(&app);

        let said = rows(&short);
        assert_eq!(said.len(), 5, "{short}");
        assert!(said[0].starts_with("Changes since def5678"), "{short}");
        for (row, opening) in
            said[1..4].iter().zip(["This thread has no record", "The changes are longer", "Only the first"])
        {
            assert!(row.starts_with(opening), "{opening:?} is not said:\n{short}");
        }
        assert!(said[4].starts_with("esc back"), "{short}");
    }

    /// A page with no row for the change of the file chosen offers no scrolling, and no rule under the list of files
    /// above nothing.
    #[test]
    fn a_page_with_no_row_for_the_change_offers_no_scrolling() {
        let (app, _) = shown(100, 4, Ok(changed()));
        let short = settled(&app);

        let rule = "─".repeat(100);
        assert_eq!(rows(&short)[1..3], ["› M crates/daemon/src/lib.rs +3 -1", "? notes.txt +2 -0"], "{short}");
        assert!(!short.contains(&rule), "{short}");
        assert!(!short.contains("scroll"), "{short}");
    }

    /// A hunk may name any line the daemon sends, and the lines after the last a number can say are numbered on, in
    /// one column and side by side, without a panic.
    #[test]
    fn a_hunk_at_the_last_line_a_number_can_say_is_numbered_on() {
        let hunk = "@@ -4294967295,2 +4294967295,2 @@\n-gone\n+come\n stays\n";
        let diff = Diff {
            since: Since::Started("abc1234".to_owned()),
            files: vec![file("far.txt", Change::Modified, Some((1, 1)), hunks(hunk))],
            cut: vec![],
        };
        let (app, _) = shown(100, 24, Ok(diff));
        let one_column = settled(&app);
        app.press("s");
        let side_by_side = settled(&app);

        let said = rows(&one_column);
        for row in ["4294967295 - gone", "4294967295 + come", "4294967296 4294967296 stays"] {
            assert!(said.contains(&row.to_owned()), "{row:?} is not shown:\n{one_column}");
        }
        let paired = rows(&side_by_side);
        for row in ["4294967295 - gone │ 4294967295 + come", "4294967296 stays │ 4294967296 stays"] {
            assert!(paired.contains(&row.to_owned()), "{row:?} is not shown:\n{side_by_side}");
        }
    }

    /// After r, the file chosen is known by its path as the daemon sent it, so of two that show alike, the one chosen
    /// stays chosen.
    #[test]
    fn the_file_chosen_is_known_again_by_its_path_as_sent_not_as_shown() {
        let alike = || Diff {
            since: Since::Started("abc1234".to_owned()),
            files: vec![
                file("x\rsame.txt", Change::Untracked, Some((1, 0)), hunks("@@ -0,0 +1 @@\n+one\n")),
                file("same.txt", Change::Untracked, Some((2, 0)), hunks("@@ -0,0 +1,2 @@\n+one\n+two\n")),
            ],
            cut: vec![],
        };
        let (app, sent) = shown(100, 24, Ok(alike()));
        app.press("tab");
        let chosen = settled(&app);
        app.press("r");
        let again = answer(&app, &sent, Ok(alike()));

        let row = "› ? same.txt +2 -0".to_owned();
        assert!(rows(&chosen).contains(&row), "{chosen}");
        assert!(rows(&again).contains(&row), "{again}");
    }

    /// What the daemon sends is cleaned as it enters the view, so a sentence is built only of clean parts: a carriage
    /// return in a path the file had, or in a reason, writes over nothing of the view's own words, a reason that shows
    /// as nothing is said to, and a line that does not start as Git starts one shows whole, without a panic.
    #[test]
    fn what_the_daemon_sends_is_cleaned_before_any_sentence_is_built_of_it() {
        let mut renamed = file("new.txt", Change::Renamed, Some((0, 0)), hunks(""));
        renamed.from = Some("old\rRENAMED".to_owned());
        let odd = file("odd.txt", Change::Modified, Some((1, 0)), hunks("@@ -1 +1 @@\n\u{e9}t\u{e9}\n"));
        let diff = Diff { since: Since::Started("abc\r1234".to_owned()), files: vec![renamed, odd], cut: vec![] };
        let (app, _) = shown(100, 24, Ok(diff));
        let read = settled(&app);
        app.press("tab");
        let odd = settled(&app);
        let (app, _) = shown(100, 24, Err("\rGit refused"));
        let overwritten = settled(&app);
        let (app, _) = shown(100, 24, Err("\r"));
        let invisible = settled(&app);

        assert!(rows(&read).iter().any(|row| row.starts_with("Renamed from RENAMED")), "{read}");
        assert!(rows(&read)[0].starts_with("Changes since the thread started, at 1234"), "{read}");
        assert!(rows(&odd).iter().any(|row| row.ends_with("\u{e9}t\u{e9}")), "{odd}");
        assert_eq!(rows(&overwritten)[1], "Cannot show the changes: Git refused", "{overwritten}");
        assert_eq!(rows(&invisible)[1], "Cannot show the changes: the reason given shows as nothing", "{invisible}");
    }

    /// Only the answer to the latest request shows: one to a request asked before it, as r or Esc and ctrl+o ask
    /// again before the first answer, is not taken, whichever comes first.
    #[test]
    fn only_the_answer_to_the_latest_request_shows() {
        let (app, sent) = showing(100, 24, earlier());
        app.press("ctrl+o");
        let first = asked(&sent);
        app.press("r");
        let mut older = changed();
        older.files.truncate(1);
        let after_older = answer_to(&app, first, Ok(older));
        let after_newer = answer(&app, &sent, Ok(changed()));
        let late = answer_to(&app, first, Err("Git cannot tell what changed"));

        assert!(after_older.contains("Reading the changes…"), "{after_older}");
        assert_eq!(rows(&after_newer)[0], "Changes since the thread started, at abc1234 3 files", "{after_newer}");
        assert_eq!(late, after_newer);
    }

    /// After r, the file chosen stays chosen by its path, wherever it now is among the files, and else the one now
    /// in its row.
    #[test]
    fn the_file_chosen_stays_chosen_by_its_path_when_the_changes_are_read_again() {
        let (app, sent) = shown(100, 24, Ok(changed()));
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

    /// An answer that will not come, as the link drops, is said to be lost, and r reads again once the link is back.
    #[test]
    fn an_answer_the_link_lost_says_so_and_r_reads_again_once_it_is_back() {
        let (app, sent) = showing(100, 24, earlier());
        app.press("ctrl+o");
        let other = settled(&app);
        app.proxy().send(crate::link::Disconnected { retrying: true, ..dropped() }).unwrap();
        let lost = settled(&app);
        app.press("r");
        let sent_while_down = sent.borrow().len();
        app.proxy().send(crate::link::Reconnected).unwrap();
        app.proxy().send(DaemonMessage::Opened { thread: earlier() }).unwrap();
        let caught_up = settled(&app);
        app.press("r");

        assert!(other.contains("Reading the changes…"), "{other}");
        assert!(lost.contains("Cannot show the changes: the link to the daemon dropped before it answered"), "{lost}");
        assert!(!lost.contains("r read again"), "{lost}");
        assert_eq!(sent_while_down, 1);
        assert!(caught_up.contains("r read again"), "{caught_up}");
        assert!(matches!(sent.borrow().last(), Some(ClientMessage::Diff { thread: THREAD, .. })));
        assert!(settled(&app).contains("Reading the changes…"));
    }

    /// A change of thousands of lines draws only the rows that fit, and scrolls by a row, a page, or to either end.
    #[test]
    fn a_long_change_draws_only_the_rows_that_fit_and_scrolls() {
        let lines: String = (1..=5000).map(|line| format!("+line {line}\n")).collect();
        let diff = Diff {
            since: Since::Started("abc1234".to_owned()),
            files: vec![file(
                "long.txt",
                Change::Untracked,
                Some((5000, 0)),
                hunks(&format!("@@ -0,0 +1,5000 @@\n{lines}")),
            )],
            cut: vec![],
        };
        let (app, _) = shown(100, 24, Ok(diff));
        let first = settled(&app);
        app.press("down");
        let down = settled(&app);
        app.press("pagedown");
        let page = settled(&app);
        app.press("end");
        let end = settled(&app);
        app.press("home");
        let home = settled(&app);

        let line = |frame: &str, at: usize| rows(frame)[at].clone();
        assert_eq!(line(&first, 4), "1 + line 1", "{first}");
        assert_eq!(line(&down, 3), "1 + line 1", "{down}");
        // A page is the 20 rows the change has, of the terminal's 24.
        assert_eq!(line(&page, 3), "21 + line 21", "{page}");
        assert_eq!(rows(&end).iter().rev().nth(1).unwrap(), "5000 + line 5000", "{end}");
        assert_eq!(home, first);
    }

    /// Changes of 5,000 lines across `files` files, in each half removed and half added in their place, after ten
    /// lines that stay.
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

    /// Measures, rather than checks, how long the changes take to show at 100 by 40: from ctrl+o to the first screen of
    /// [`five_thousand_lines`], across 50 files and in one, decoded from the line the daemon sends as the link decodes
    /// it, and each key after that scrolls, chooses a file, or shows the change another way. `bin/measure` runs it, in
    /// release.
    #[test]
    #[ignore = "a measurement, which bin/measure runs"]
    fn measure_the_time_to_show_and_scroll_the_changes() {
        for files in [50, 1] {
            measure_changes(files);
        }
    }

    fn measure_changes(files: usize) {
        use std::time::{Duration, Instant};
        let (app, sent) = showing(100, 40, earlier());
        let diff = five_thousand_lines(files);
        let line = nullcode_protocol::encode(&DaemonMessage::Diff { thread: THREAD, request: 0, diff });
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
                let mut message: DaemonMessage = nullcode_protocol::decode(line.trim_end()).unwrap();
                if let DaemonMessage::Diff { request, .. } = &mut message {
                    *request = asked(&sent);
                }
                app.proxy().send(message).unwrap();
            }));
            app.press("escape");
            settled(&app);
        }
        app.press("ctrl+o");
        app.proxy().send(nullcode_protocol::decode::<DaemonMessage>(line.trim_end()).unwrap()).unwrap();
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
