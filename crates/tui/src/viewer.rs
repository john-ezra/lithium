//! A file a thread names, beside it, as T3 Code's file viewer shows one: read whole by the daemon of the thread's
//! machine, read-only, opened at the line named, and scrolled and searched with the keys. Only the rows that fit are
//! drawn, each colored by its language and cleaned of what would reach the terminal as a command as it is, so that a
//! file of any length the daemon sends costs what a screenful does to show; a search reads the whole file once a key,
//! and keeps no list of matches.

use crate::click::Clicks;
use crate::companions::{CompanionPane, PaneDrawFacts, PaneSurroundings};
use crate::feature::{Answer, Ask, Context, Feature, Model};
use crate::find::{self, FindStyles};
use crate::fit::{broken, columns, cut_end, shown_reason, wrapped};
use crate::frame::Room;
use crate::highlight;
use crate::keys::{Command, Hint, Reach};
use crate::keys_line::KeysLine;
use crate::links::Target;
use crate::panes::Companion;
use lithium_client::daemons::Ticket;
use lithium_client::link::{DROPPED, UNREACHED};
use lithium_client::machine::Machine;
use lithium_protocol::{ClientMessage, DaemonMessage, folded};
use opentui::input::{KeyCode, KeyEvent, Modifiers};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::{Span, Style};
use opentui::syntax::Capture;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

/// A file by its path, as [`crate::links::named`] spells it, since T3 Code keeps one view of each path. It is passed as
/// cheaply as the other panes' names, by a handle to the path, and saved as the path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileId(usize);

thread_local! {
    /// Each path met, once, at its handle's place.
    static PATHS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

impl FileId {
    pub fn of(path: &str) -> Self {
        PATHS.with_borrow_mut(|paths| match paths.iter().position(|met| met == path) {
            Some(at) => Self(at),
            None => {
                paths.push(path.to_owned());
                Self(paths.len() - 1)
            }
        })
    }

    pub fn path(self) -> String {
        PATHS.with_borrow(|paths| paths[self.0].clone())
    }
}

impl Serialize for FileId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.path().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FileId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(|path| Self::of(&path))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ViewerRequest {
    Close,
    Read,
    /// In the user's editor, at this line, counted from one.
    Edit(u32),
}

enum State {
    Reading,
    Read(LoadedFile),
    Refused(String),
}

/// As T3 Code searches at most: past it, its plain viewer for large files has no find.
const SEARCHED_MOST: usize = 64 * 1024 * 1024;

/// As far as a diff is colored. What colors a file is held whole, about eight times the file, and is found at about a
/// third of a second a megabyte.
const COLORED_MOST: usize = 4 * 1024 * 1024;

/// What colors the lines of the file a read brought, found apart from the interface. Taken by the pane that asked.
pub struct FileHighlight {
    read: Ticket,
    lines: Cell<Vec<Vec<Capture>>>,
}

struct LoadedFile {
    text: Arc<str>,
    /// Where each line starts in `text`.
    starts: Vec<usize>,
    /// `text` with each character folded as find compares them, where that keeps its length, so that what is found in
    /// it is at the same bytes in `text`. Made when the file is first searched.
    folded: OnceCell<String>,
    /// Each line's, once found; until then the file shows in one color.
    colors: Vec<Vec<Capture>>,
}

impl LoadedFile {
    fn new(text: &str) -> Self {
        let breaks = text.match_indices('\n').map(|(at, _)| at + 1).filter(|at| *at < text.len());
        let starts = std::iter::once(0).chain(breaks).collect();
        Self { text: text.into(), starts, folded: OnceCell::new(), colors: Vec::new() }
    }

    fn count(&self) -> usize {
        self.starts.len()
    }

    /// The bytes of a line in `text`, without its line break.
    fn bytes(&self, number: usize) -> Range<usize> {
        let last = || self.text.strip_suffix('\n').unwrap_or(&self.text).len();
        self.starts[number]..self.starts.get(number + 1).map_or_else(last, |next| next - 1)
    }

    /// As it shows.
    fn line(&self, number: usize) -> String {
        shown(&self.text[self.bytes(number)])
    }

    /// As it shows, in the colors of its language.
    fn colored(&self, number: usize) -> Vec<Span<'static>> {
        let captures = self.colors.get(number).map_or(&[][..], Vec::as_slice);
        let mut spans = highlight::colored(&self.text[self.bytes(number)], captures);
        for span in &mut spans {
            span.content = Cow::Owned(shown(&span.content));
        }
        spans
    }

    fn line_of(&self, byte: usize) -> usize {
        self.starts.partition_point(|start| *start <= byte).saturating_sub(1)
    }

    fn searchable(&self) -> bool {
        self.text.len() <= SEARCHED_MOST
    }

    fn folded(&self) -> &str {
        self.folded.get_or_init(|| {
            let kept = |character: char| Some(folded(character)).filter(|to| to.len_utf8() == character.len_utf8());
            self.text.chars().map(|character| kept(character).unwrap_or(character)).collect()
        })
    }
}

/// A tab as four spaces, as Lithium shows one elsewhere; a carriage return, which ends a Windows line, as nothing; and
/// any other control character, which would reach the terminal as a command, as a `•`, as T3 Code's editor marks one.
fn shows_as(character: char) -> Option<&'static str> {
    match character {
        '\t' => Some("    "),
        '\r' => Some(""),
        character if character.is_control() => Some("•"),
        _ => None,
    }
}

fn shown(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for character in text.chars() {
        match shows_as(character) {
            Some(written) => shown.push_str(written),
            None => shown.push(character),
        }
    }
    shown
}

/// Where byte `at` of a line as read is in the line as it shows.
fn shown_at(line: &str, at: usize) -> usize {
    line[..at].chars().map(|character| shows_as(character).map_or(character.len_utf8(), str::len)).sum()
}

/// The first row shown: a line, and how many of its rows are above.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Top {
    line: usize,
    row: usize,
}

/// Matches never overlap, each found after the one before it ends, as find finds them in a conversation.
struct Finding {
    query: String,
    /// `query` folded, as it is sought in [`LoadedFile::folded`].
    sought: String,
    total: usize,
    /// The match stepped to: the byte it starts at in the file, and how many come before it.
    at: Option<(usize, usize)>,
}

pub struct FilePane {
    pub view: View,
    id: FileId,
    bar: View,
    title: Text,
    status: Text,
    rows: View,
    finding_line: Text,
    keys: Text,
    pub named: KeysLine,
    room: Room,
    state: State,
    /// The latest read, until it is answered.
    asked: Option<Ticket>,
    /// The request whose answer shows.
    read: Option<Ticket>,
    /// The line the link named, from one, marked once read; brought into sight once, as it is first drawn.
    line: Option<u32>,
    reveal: bool,
    top: Top,
    wheeled: Rc<Cell<isize>>,
    finding: Option<Finding>,
    /// The lines the last frame drew.
    shown: Range<usize>,
}

impl FilePane {
    pub fn new(app: &App, id: FileId, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let bar =
            View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).height(1).child(&title).child(&status);
        let rows = View::new(app).column().grow(1.0).overflow(Overflow::Hidden);
        let finding_line = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        named.clicked_in(&keys);
        let view = View::new(app).column().child(&bar).child(&rows).child(&finding_line).child(&keys).visible(false);
        let wheeled = Rc::new(Cell::new(0));
        clicks.wheel(&rows, {
            let wheeled = wheeled.clone();
            move |by| wheeled.set(wheeled.get() + by)
        });
        Self {
            view,
            id,
            bar,
            title,
            status,
            rows,
            finding_line,
            keys,
            named,
            room: Room::new(0, 0),
            state: State::Reading,
            asked: None,
            read: None,
            line: None,
            reveal: false,
            top: Top::default(),
            wheeled,
            finding: None,
            shown: 0..0,
        }
    }

    /// As a link names one: marked, and brought into sight once the file shows.
    pub fn show_line(&mut self, line: u32) {
        (self.line, self.reveal) = (Some(line), true);
    }

    /// Only the latest request's answer is taken. One that failed leaves no earlier read in place, since the file may
    /// be gone. `named` is the file's path, which says its language.
    pub fn answered(&mut self, app: &App, ticket: Ticket, said: Result<&str, &str>, named: &str) -> bool {
        if self.asked != Some(ticket) {
            return false;
        }
        (self.asked, self.read) = (None, Some(ticket));
        self.state = match said {
            Ok(text) => {
                let read = LoadedFile::new(text);
                if text.len() <= COLORED_MOST {
                    color(app, ticket, Arc::clone(&read.text), named.to_owned());
                }
                State::Read(read)
            }
            Err(why) => State::Refused(format!("Cannot show it: {}", shown_reason(app, why))),
        };
        self.search(app);
        true
    }

    /// Only what colors the file this pane last read.
    pub fn colored(&mut self, colored: &FileHighlight) -> bool {
        let State::Read(read) = &mut self.state else { return false };
        if self.read != Some(colored.read) {
            return false;
        }
        read.colors = colored.lines.take();
        true
    }

    pub fn unanswered(&mut self, app: &App, why: &str) {
        if self.asked.take().is_some() {
            self.not_read(app, why);
        }
    }

    fn not_read(&mut self, app: &App, why: &str) {
        self.state = State::Refused(format!("Cannot show it: {}", shown_reason(app, why)));
    }

    pub fn find(&mut self, app: &App) {
        if let State::Read(read) = &self.state
            && !read.searchable()
        {
            return;
        }
        if self.finding.is_none() {
            self.finding = Some(Finding { query: String::new(), sought: String::new(), total: 0, at: None });
        }
        self.search(app);
    }

    /// Into find's query, while find is open.
    pub fn paste(&mut self, app: &App, text: &str) {
        let Some(finding) = &mut self.finding else { return };
        finding.query.extend(text.chars().filter(|character| !character.is_control()));
        self.search(app);
    }

    /// Its own keys: the rest, the screen's.
    pub fn key(&mut self, app: &App, key: &KeyEvent) -> Option<ViewerRequest> {
        if self.finding.is_some() {
            let typed = match key.code {
                KeyCode::Char(character)
                    if ![Modifiers::CTRL, Modifiers::ALT, Modifiers::SUPER]
                        .iter()
                        .any(|held| key.modifiers.contains(*held)) =>
                {
                    Some(character)
                }
                _ => None,
            };
            let query = self.finding.as_mut().map(|finding| &mut finding.query);
            match (query, typed) {
                _ if key.matches("escape") => self.finding = None,
                _ if key.matches("enter") => self.step(app, true),
                _ if key.matches("shift+enter") => self.step(app, false),
                (Some(query), _) if key.matches("backspace") => {
                    query.pop();
                    self.search(app);
                }
                (Some(query), Some(typed)) => {
                    query.push(typed);
                    self.search(app);
                }
                _ => self.scroll_key(app, key),
            }
            return None;
        }
        match () {
            () if key.matches("escape") => Some(ViewerRequest::Close),
            () if key.matches("r") => Some(ViewerRequest::Read),
            // As T3 Code opens any file in the editor, those its viewer will not show included.
            () if key.matches("e") => Some(ViewerRequest::Edit(self.line_in_sight())),
            () => {
                self.scroll_key(app, key);
                None
            }
        }
    }

    /// The line named where it shows, else the first shown.
    fn line_in_sight(&self) -> u32 {
        if !matches!(self.state, State::Read(_)) {
            return self.line.unwrap_or(1);
        }
        let named = self.line.filter(|line| self.shown.contains(&(*line as usize).saturating_sub(1)));
        named.unwrap_or(u32::try_from(self.shown.start + 1).unwrap_or(u32::MAX))
    }

    fn scroll_key(&mut self, app: &App, key: &KeyEvent) {
        let page = isize::try_from(self.body_rows()).unwrap_or(1).max(1);
        match () {
            () if key.matches("up") => self.scroll(app, -1),
            () if key.matches("down") => self.scroll(app, 1),
            () if key.matches("pageup") => self.scroll(app, -page),
            () if key.matches("pagedown") || key.matches("space") => self.scroll(app, page),
            () if key.matches("home") => self.top = Top::default(),
            () if key.matches("end") => self.top = self.last_top(app),
            () => {}
        }
    }

    fn width(&self) -> usize {
        let State::Read(read) = &self.state else { return 0 };
        // The number, a gap after it, and a column each side.
        usize::from(self.room.width()).saturating_sub(digits(read.count()) + 3).max(1)
    }

    fn body_rows(&self) -> usize {
        let finding = usize::from(self.finding.is_some());
        usize::from(self.room.height()).saturating_sub(1 + self.named.rows().max(1) + finding)
    }

    fn rows_of(&self, app: &App, read: &LoadedFile, number: usize) -> usize {
        broken(app, &read.line(number), self.width()).len().max(1)
    }

    /// Where the last line's last row is the last row shown.
    fn last_top(&self, app: &App) -> Top {
        let State::Read(read) = &self.state else { return Top::default() };
        let mut left = self.body_rows().max(1);
        for number in (0..read.count()).rev() {
            let rows = self.rows_of(app, read, number);
            if rows >= left {
                return Top { line: number, row: rows - left };
            }
            left -= rows;
        }
        Top::default()
    }

    fn scroll(&mut self, app: &App, by: isize) {
        let State::Read(read) = &self.state else { return };
        let mut top = self.top;
        let mut left = by.unsigned_abs();
        if by > 0 {
            while left > 0 && top.line < read.count() {
                let rows = self.rows_of(app, read, top.line);
                if top.row + left < rows {
                    top.row += left;
                    break;
                }
                left -= rows - top.row;
                top = Top { line: top.line + 1, row: 0 };
            }
        } else {
            while left > 0 {
                if left <= top.row {
                    top.row -= left;
                    break;
                }
                let Some(line) = top.line.checked_sub(1) else {
                    top.row = 0;
                    break;
                };
                left -= top.row + 1;
                top = Top { line, row: self.rows_of(app, read, line) - 1 };
            }
        }
        self.top = top.min(self.last_top(app));
    }

    /// With a third of the rows above it, counted as they are drawn, where the file goes on that far.
    fn bring(&mut self, app: &App, line: usize) {
        let State::Read(read) = &self.state else { return };
        self.top = Top { line: line.min(read.count().saturating_sub(1)), row: 0 };
        self.scroll(app, -isize::try_from(self.body_rows() / 3).unwrap_or(0));
    }

    /// From the first match at or after the top line shown.
    fn search(&mut self, app: &App) {
        let (Some(finding), State::Read(read)) = (&mut self.finding, &self.state) else { return };
        finding.sought = find::sought(&finding.query).into_iter().collect();
        (finding.total, finding.at) = (0, None);
        if finding.sought.is_empty() || !read.searchable() {
            return;
        }
        let from = read.starts[self.top.line.min(read.count() - 1)];
        let mut first = None;
        for (byte, _) in read.folded().match_indices(&finding.sought) {
            first = first.or(Some((byte, 0)));
            if finding.at.is_none() && byte >= from {
                finding.at = Some((byte, finding.total));
            }
            finding.total += 1;
        }
        finding.at = finding.at.or(first);
        self.bring_match(app);
    }

    /// Round to the first from the last, and to the last from the first.
    fn step(&mut self, app: &App, forward: bool) {
        let (Some(finding), State::Read(read)) = (&mut self.finding, &self.state) else { return };
        let Some((byte, before)) = finding.at else { return };
        let (folded, sought, total) = (read.folded(), finding.sought.as_str(), finding.total);
        finding.at = if forward {
            let after = byte + sought.len();
            let next = folded[after..].find(sought).map(|found| (after + found, before + 1));
            next.or_else(|| Some((folded.find(sought)?, 0)))
        } else {
            let previous = folded[..byte].rfind(sought).map(|found| (found, before.saturating_sub(1)));
            previous.or_else(|| Some((folded.rfind(sought)?, total - 1)))
        };
        self.bring_match(app);
    }

    /// Unless it shows already.
    fn bring_match(&mut self, app: &App) {
        let (Some(finding), State::Read(read)) = (&self.finding, &self.state) else { return };
        let Some((byte, _)) = finding.at else { return };
        let line = read.line_of(byte);
        // Wholly drawn: neither the first line, where its first rows are scrolled away, nor the last, which may be cut.
        let whole = (line > self.shown.start || self.top.row == 0) && line + 1 < self.shown.end;
        if !(self.shown.contains(&line) && whole) {
            self.bring(app, line);
        }
    }

    /// `title` names the file; `status` stands in for what it says of the file, where its daemon cannot be reached.
    /// `edits` says whether the editor's key works; `others` are the screen's keys for the projects, find, and the next
    /// pane.
    pub fn draw(
        &mut self,
        app: &App,
        title: &str,
        status: Option<&str>,
        lit: bool,
        edits: bool,
        others: [Option<Hint>; 3],
    ) {
        let theme = app.theme();
        let (fill, words) = if lit { (theme.highlight_bg, theme.highlight_fg) } else { (theme.surface, theme.muted) };
        let width = usize::from(self.room.width());
        let inside = width.saturating_sub(2);
        self.bar.bg(fill);
        let status = status.map_or_else(|| self.status_word(), str::to_owned);
        let status = cut_end(app, &status, inside);
        let room = inside.saturating_sub(columns(app, &status) + usize::from(!status.is_empty()));
        self.title.fg(words).set_text(crate::fit::cut_start(app, title, room));
        self.status.fg(words).set_text(status);
        let [threads, find, next] = others;
        let read = matches!(self.state, State::Read(_));
        let hints = match &self.finding {
            Some(_) => vec![
                Some(Hint::own("esc", "end find")),
                Some(Hint::own("enter", "next")),
                Some(Hint::own("shift+enter", "previous")),
                read.then(|| Hint::own("↑↓", "scroll")),
                Some(Hint::own("ctrl+c", "quit")),
            ],
            None => vec![
                Some(Hint::own("esc", "close")),
                read.then(|| Hint::own("↑↓", "scroll")),
                find.filter(|_| matches!(&self.state, State::Read(read) if read.searchable())),
                edits.then(|| Hint::own("e", "editor")),
                Some(Hint::own("r", "read again")),
                threads,
                Some(Hint::own("ctrl+c", "quit")),
                next,
            ],
        };
        let keys = self.named.row(app, hints.into_iter().flatten().collect(), width);
        self.keys.fg(theme.muted).set_text(keys);
        self.keys.height(u16::try_from(self.named.rows()).unwrap_or(u16::MAX));
        self.draw_finding(app, &theme, inside);
        self.draw_rows(app, &theme);
    }

    fn status_word(&self) -> String {
        match &self.state {
            State::Reading => "reading".to_owned(),
            State::Refused(_) => String::new(),
            State::Read(read) if read.count() == 1 => "1 line".to_owned(),
            State::Read(read) => format!("{} lines", read.count()),
        }
    }

    fn draw_finding(&self, app: &App, theme: &Theme, inside: usize) {
        let Some(finding) = &self.finding else {
            self.finding_line.visible(false);
            return;
        };
        let count = match (finding.at, finding.total) {
            (_, 0) if finding.sought.is_empty() => String::new(),
            (_, 0) => " 0/0".to_owned(),
            (at, total) => format!(" {}/{total}", at.map_or(0, |(_, before)| before) + 1),
        };
        let room = inside.saturating_sub(columns(app, "Find ") + columns(app, &count) + 1);
        let query = crate::fit::cut_start(app, &crate::fit::one_line(app, &finding.query), room);
        let none = finding.total == 0 && !finding.sought.is_empty();
        let spans = vec![
            Span::styled("Find ", Style::new().fg(theme.muted)),
            Span::styled(format!("{query}▏"), Style::new().fg(theme.foreground)),
            Span::styled(count, Style::new().fg(if none { theme.error } else { theme.muted })),
        ];
        self.finding_line.set_text(spans).visible(true);
    }

    fn draw_rows(&mut self, app: &App, theme: &Theme) {
        self.rows.clear();
        let wheeled = self.wheeled.replace(0);
        if wheeled != 0 {
            self.scroll(app, wheeled);
        }
        let inside = usize::from(self.room.width()).saturating_sub(2);
        let rows = self.body_rows();
        let said = match &self.state {
            State::Reading => Some(("Reading the file…".to_owned(), theme.muted)),
            State::Refused(why) => Some((why.clone(), theme.error)),
            State::Read(_) => None,
        };
        if let Some((said, color)) = said {
            for line in wrapped(app, &said, inside).into_iter().take(rows) {
                self.rows.add(&Text::new(app, line).fg(color).padding_x(1).wrap(WrapMode::None));
            }
            return;
        }
        if std::mem::take(&mut self.reveal)
            && let Some(line) = self.line
        {
            self.bring(app, (line as usize).saturating_sub(1));
        }
        self.top = self.top.min(self.last_top(app));
        let State::Read(read) = &self.state else { return };
        let (width, digits) = (self.width(), digits(read.count()));
        let marked = self.line.map(|line| (line as usize).saturating_sub(1));
        let look = FindStyles::new(theme);
        let (mut number, mut skip, mut left) = (self.top.line, self.top.row, rows);
        while left > 0 && number < read.count() {
            let line = read.line(number);
            let spans = self.marked_spans(&look, read, number);
            let mut start = 0;
            for (row, piece) in broken(app, &line, width).into_iter().enumerate() {
                let range = start..start + piece.len();
                start = range.end;
                if row < skip || left == 0 {
                    continue;
                }
                let gutter = if row == 0 { format!("{:>digits$} ", number + 1) } else { " ".repeat(digits + 1) };
                let here = marked == Some(number);
                let gutter = Text::new(app, gutter).fg(if here { theme.foreground } else { theme.muted }).shrink(0.0);
                let text = Text::new(app, within(&spans, range)).fg(theme.foreground).wrap(WrapMode::None).grow(1.0);
                let shown =
                    View::new(app).row().padding_x(1).height(1).overflow(Overflow::Hidden).child(&gutter).child(&text);
                if here {
                    shown.bg(theme.surface);
                }
                self.rows.add(&shown);
                left -= 1;
            }
            (skip, number) = (0, number + 1);
        }
        self.shown = self.top.line..number;
    }

    fn marked_spans(&self, look: &FindStyles, read: &LoadedFile, number: usize) -> Vec<Span<'static>> {
        let spans = read.colored(number);
        let Some(finding) = self.finding.as_ref().filter(|finding| finding.total > 0) else { return spans };
        let bytes = read.bytes(number);
        let (raw, length) = (&read.text[bytes.clone()], finding.sought.len());
        let starts: Vec<usize> =
            read.folded()[bytes.clone()].match_indices(&finding.sought).map(|(at, _)| at).collect();
        if starts.is_empty() {
            return spans;
        }
        let active = finding.at.and_then(|(byte, _)| starts.iter().position(|start| bytes.start + start == byte));
        let ranges: Vec<Range<usize>> =
            starts.into_iter().map(|start| shown_at(raw, start)..shown_at(raw, start + length)).collect();
        find::marked(spans, |span| span, &ranges, active, look)
    }
}

/// Apart from the interface, since a large file takes a second to color. The colors come once found.
fn color(app: &App, read: Ticket, text: Arc<str>, named: String) {
    let proxy = app.proxy();
    std::thread::spawn(move || {
        if let Some(lines) = highlight::captured_lines(&text, &named) {
            let _ = proxy.send(FileHighlight { read, lines: Cell::new(lines) });
        }
    });
}

/// The part of `spans`, read together, in the byte `range`.
fn within(spans: &[Span<'static>], range: Range<usize>) -> Vec<Span<'static>> {
    let mut cut = Vec::new();
    let mut start = 0;
    for span in spans {
        let end = start + span.content.len();
        let (from, to) = (range.start.max(start), range.end.min(end));
        if from < to {
            let mut part = span.clone();
            part.content = Cow::Owned(span.content[from - start..to - start].to_owned());
            cut.push(part);
        }
        start = end;
    }
    cut
}

fn digits(count: usize) -> usize {
    count.max(1).to_string().len()
}

/// Its find is its own, as the page's is the page's.
impl Feature for FilePane {
    fn available(&self, _: &App, command: Command, model: &Model) -> bool {
        command == Command::Find && model.shown().is_some()
    }

    fn run(&mut self, app: &App, command: Command, _: &mut dyn Context) {
        if command == Command::Find {
            self.find(app);
        }
    }

    fn heard(&mut self, app: &App, ticket: Ticket, _machine: Machine, answer: Answer, _cx: &mut dyn Context) {
        if self.asked != Some(ticket) {
            return;
        }
        match answer {
            Answer::Said(DaemonMessage::File { text, .. }) => {
                self.answered(app, ticket, Ok(text), &self.id.path());
            }
            Answer::Said(DaemonMessage::NoFile { reason, .. }) => {
                self.answered(app, ticket, Err(reason), &self.id.path());
            }
            Answer::Said(_) | Answer::Machines(_) => {}
            Answer::Dropped => self.unanswered(app, DROPPED),
        }
    }
}

impl CompanionPane for FilePane {
    fn view(&self) -> &View {
        &self.view
    }

    fn room(&self) -> &Room {
        &self.room
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in the file", self.named.all())
    }

    fn kind(&self) -> Reach {
        Reach::FILE
    }

    fn engaged(&mut self, app: &App, around: &mut PaneSurroundings) {
        self.read(app, around);
    }

    fn key(&mut self, app: &App, key: &KeyEvent, around: &mut PaneSurroundings) -> bool {
        match FilePane::key(self, app, key) {
            Some(ViewerRequest::Close) => {
                around.close();
                return true;
            }
            Some(ViewerRequest::Read) => self.read(app, around),
            Some(ViewerRequest::Edit(line)) => {
                if around.thread().is_none() {
                    return true;
                }
                let target = Target::File { path: self.id.path(), line: Some(line) };
                around.queue(Ask::Follow { target, elsewhere: true });
            }
            None => {}
        }
        around.draw();
        !key.matches("ctrl+c")
    }

    fn paste(&mut self, app: &App, text: &str, around: &mut PaneSurroundings) {
        FilePane::paste(self, app, text);
        around.draw();
    }

    /// Its bar names the file from the thread's folder where it is inside it.
    fn draw(&mut self, app: &App, around: &PaneSurroundings, drawing: &PaneDrawFacts) {
        let lit = around.has_keys(Companion::File(self.id));
        let others = [Command::Threads, Command::Find, Command::NextPane].map(|command| drawing.key(command));
        let path = self.id.path();
        let folder = around.thread().map(|thread| format!("{}/", thread.folder)).unwrap_or_default();
        let title = path.strip_prefix(&folder).unwrap_or(&path).to_owned();
        let edits = around.on == Machine::HERE;
        FilePane::draw(self, app, &title, around.down(around.on), lit, edits, others);
    }

    fn feature(&self) -> Option<&dyn Feature> {
        Some(self)
    }

    fn feature_mut(&mut self) -> Option<&mut dyn Feature> {
        Some(self)
    }

    /// What it was reading is no longer waited on.
    fn released(&mut self, around: &mut PaneSurroundings) {
        if let Some(asked) = self.asked.take() {
            around.stop_hearing(asked);
        }
    }
}

impl FilePane {
    pub fn read(&mut self, app: &App, cx: &mut dyn Context) {
        let model = cx.model();
        let Some(thread) = model.shown() else { return };
        let up = model.up(thread.machine);
        if let Some(replaced) = self.asked.take() {
            cx.stop_hearing(replaced);
        }
        let asked = ClientMessage::File { thread: thread.id, path: self.id.path() };
        self.asked = up.then(|| cx.request(thread.machine, asked)).flatten();
        if self.asked.is_none() {
            self.not_read(app, if up { DROPPED } else { UNREACHED });
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::screen::StartPage;
    use crate::testing::*;
    use lithium_protocol::{ClientMessage, DaemonLine, DaemonMessage};

    /// The same path may name a file on each machine, and only the thread's own is the one it meant.
    #[test]
    fn a_file_is_read_on_the_machine_of_the_thread_that_names_it() {
        let mut thread = earlier();
        thread.items[1].text = "Changed `src/main.rs:3`.".to_owned();
        let start = StartPage::Thread(Box::new(thread));
        let (app, machines, sent) = among(160, 24, start, &["mini"], |machines| machines.named("mini").unwrap());
        app.press("alt+u");
        app.press("enter");

        let asked: Vec<_> = sent
            .borrow()
            .iter()
            .filter_map(|(machine, message)| match message {
                ClientMessage::File { path, .. } => Some((Some(*machine), path.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(asked, [(machines.named("mini"), "/home/someone/project/src/main.rs".to_owned())]);
    }

    /// A reply may name a line that a later edit took away.
    #[test]
    fn a_line_past_the_end_opens_the_file_at_its_end() {
        let mut thread = earlier();
        thread.items[1].text = "Changed `src/main.rs:12`.".to_owned();
        let (app, _) = showing(160, 24, thread);
        app.press("alt+u");
        app.press("enter");
        let request = request_of(|message| matches!(message, ClientMessage::File { .. }));
        let text: String = (1..=10).map(|n| format!("line {n}\n")).collect();
        app.proxy().send(DaemonLine::answer(request, DaemonMessage::File { thread: THREAD, text })).unwrap();

        let shown = app.render().text();
        assert!(shown.contains("10 line 10"), "not at its end:\n{shown}");
    }
}
