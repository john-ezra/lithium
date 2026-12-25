//! The file viewer drawn in a terminal. What it shows and what its keys do are the client library's, in
//! [`lithium_client::viewer`]. Source draws the rows in sight and keeps those a drag selects. An image is as large as
//! the pane allows, as the large view has one as large as the terminal does.

mod preview;

use self::preview::Preview;
use crate::click::Clicks;
use crate::companions::{CompanionPane, PaneDrawFacts, PaneSurroundings};
use crate::feature::{Answer, Ask, Context, Feature, Keyed, Model};
use crate::find::{self, FindStyles};
use crate::fit::{broken, columns, cut_end, one_line, wrapped};
use crate::frame::{Lane, Room};
use crate::highlight;
use crate::keys_line::KeysLine;
use crate::links::{self, Target};
use crate::picture::{Picture, Shape};
use crate::selecting::{Rows, Selecting};
use lithium_client::conversation::links::is_picture;
use lithium_client::daemons::{Daemons, Ticket};
use lithium_client::keys::{Command, Hint, Reach};
use lithium_client::link::{DROPPED, UNREACHED};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::panes::FileId;
use lithium_client::response::Response;
use lithium_client::response::files::FilesResponse;
use lithium_client::viewer::{self, Does, FileText, Finding, Read, Scroll, Standing, shown};
use opentui::input::{KeyCode, KeyEvent, Modifiers};
use opentui::native::{Image, WrapMode};
use opentui::prelude::*;
use opentui::style::{Span, Style};
use opentui::syntax::Capture;
use std::borrow::Cow;
use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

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
    Picture(LoadedPicture),
    Refused(String),
}

struct LoadedPicture {
    picture: Picture,
    /// Its own size, in pixels.
    size: (u32, u32),
    /// The shape of the terminal's cells as it was last fitted by.
    cells: f64,
}

/// What colors the lines of the file a read brought, found apart from the interface. Taken by the pane that asked.
pub struct FileHighlight {
    read: Ticket,
    lines: Cell<Vec<Vec<Capture>>>,
}

struct LoadedFile {
    file: FileText,
    /// Each line's, once found; until then the file shows in one color.
    colors: Vec<Vec<Capture>>,
}

impl LoadedFile {
    fn new(text: &str) -> Self {
        Self { file: FileText::new(text), colors: Vec::new() }
    }

    fn count(&self) -> usize {
        self.file.count()
    }

    fn line(&self, number: usize) -> String {
        self.file.line(number)
    }

    /// As it shows, in the colors of its language.
    fn colored(&self, number: usize) -> Vec<Span<'static>> {
        let captures = self.colors.get(number).map_or(&[][..], Vec::as_slice);
        let mut spans = highlight::colored(&self.file.text()[self.file.bytes(number)], captures);
        for span in &mut spans {
            span.content = Cow::Owned(shown(&span.content));
        }
        spans
    }
}

/// The first row shown: a line, and how many of its rows are above.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Top {
    line: usize,
    row: usize,
}

/// A drag stays on one text widget even as the window grows to include the rows it has passed.
struct SourceWindow {
    area: SourceArea,
    /// Which part of the file the cells of the original selection refer to.
    origin: Top,
    selection: Rows<Top>,
    gutter: Text,
    text: Text,
    mark: View,
}

#[derive(PartialEq, Eq)]
struct SourceArea {
    read: Option<Ticket>,
    width: usize,
    rows: usize,
}

impl SourceWindow {
    fn new(app: &App, parent: &View, area: SourceArea, origin: Top, digits: usize, selecting: &Selecting) -> Self {
        let gutter = Text::new(app, "").selectable(false).width(digits + 1).wrap(WrapMode::None);
        let text = Text::new(app, "").width(area.width).height(area.rows).wrap(WrapMode::Char);
        let mark = View::new(app).absolute().z_index(-1).position(Edge::Left, 0).position(Edge::Right, 0);
        parent
            .clear()
            .add(&View::new(app).row().padding_x(1).height(area.rows).child(&mark).child(&gutter).child(&text));
        Self { area, origin, selection: selecting.rows(&text, origin), gutter, text, mark }
    }
}

pub struct FilePane {
    pub view: View,
    id: FileId,
    bar: View,
    title: Text,
    status: Text,
    rows: View,
    selecting: Selecting,
    window: Option<SourceWindow>,
    preview: Option<Preview>,
    lane: Lane,
    readable: Option<bool>,
    source: bool,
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
        let body = View::new(app).column().grow(1.0).child(&rows);
        let lane = Lane::new(Room::default(), &[&body]);
        let across = View::new(app).column().grow(1.0).child(&body);
        let view = View::new(app).column().child(&bar).child(&across).visible(false);
        let preview = Preview::for_path(app, &id.path());
        if let Some(preview) = &preview {
            clicks.selecting.scroll_box(&preview.scroll);
            body.add(&preview.scroll);
        }
        body.add(&finding_line).add(&keys);
        let wheeled = Rc::new(Cell::new(0));
        clicks.wheel(&across, {
            let wheeled = wheeled.clone();
            move |by| wheeled.set(wheeled.get() + by)
        });
        Self {
            view,
            id,
            bar,
            title,
            status,
            selecting: clicks.selecting.clone(),
            rows,
            window: None,
            preview,
            lane,
            readable: None,
            source: false,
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
        self.source = true;
        (self.line, self.reveal) = (Some(line), true);
    }

    /// One that failed leaves no earlier read in place, since the file may be gone. `named` is the file's path, which
    /// says its language.
    fn answered(&mut self, app: &App, ticket: Ticket, said: Result<&str, &str>, named: &str) {
        (self.asked, self.read) = (None, Some(ticket));
        self.state = match said {
            Ok(text) => {
                let read = LoadedFile::new(text);
                if read.file.formatted() {
                    color(app, ticket, Arc::clone(read.file.text()), named.to_owned());
                }
                State::Read(read)
            }
            Err(why) => State::Refused(viewer::refused(&one_line(app, why))),
        };
        self.search(app);
    }

    /// As [`FilePane::answered`], of an image.
    fn pictured(&mut self, app: &App, ticket: Ticket, said: Result<&[u8], &str>, named: &str) {
        (self.asked, self.read) = (None, Some(ticket));
        let drawn = said.and_then(|bytes| {
            let image = Image::decode(app.session().context(), bytes).map_err(|_| viewer::UNDRAWN)?;
            let size = image.info().map(|info| (info.width, info.height)).map_err(|_| viewer::UNDRAWN)?;
            Ok((image, size))
        });
        let (image, size) = match drawn {
            Ok(drawn) => drawn,
            Err(why) => return self.not_read(app, why),
        };
        let label = one_line(app, named.rsplit(['/', '\\']).next().unwrap_or(named));
        let picture = Picture::new(app, &label, Shape::whole(app));
        picture.show(&image);
        self.window = None;
        let stage = View::new(app).column().grow(1.0).align_items(Align::Center).justify(Justify::Center);
        self.rows.clear().add(&stage.child(picture.view()));
        self.state = State::Picture(LoadedPicture { picture, size, cells: app.session().cell_aspect() });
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
        self.state = State::Refused(viewer::refused(&one_line(app, why)));
    }

    pub fn find(&mut self, app: &App) {
        if let State::Read(read) = &self.state
            && !read.file.searchable()
        {
            return;
        }
        if self.active_preview().is_some() {
            self.top = Top { line: self.line_in_sight() as usize - 1, row: 0 };
            self.shown = 0..0;
        }
        self.source = true;
        if self.finding.is_none() {
            self.finding = Some(Finding::default());
        }
        self.search(app);
    }

    fn available_preview(&self) -> Option<&Preview> {
        let State::Read(read) = &self.state else { return None };
        self.preview.as_ref().filter(|_| read.file.formatted())
    }

    fn active_preview(&self) -> Option<&Preview> {
        self.available_preview().filter(|_| !self.source)
    }

    /// Into find's query, while find is open.
    pub fn paste(&mut self, app: &App, text: &str) {
        let Some(finding) = &mut self.finding else { return };
        finding.query.extend(text.chars().filter(|character| !character.is_control()));
        self.search(app);
    }

    /// How it stands, for what its keys do and the words it says. `edits` says whether the editor's key works.
    fn standing(&self, edits: bool) -> Standing {
        let read = match &self.state {
            State::Read(read) => Some(read),
            _ => None,
        };
        Standing {
            finding: self.finding.is_some(),
            read: read.is_some(),
            searchable: read.is_some_and(|read| read.file.searchable()),
            previews: self.available_preview().is_some(),
            source: self.source,
            readable: self.readable.unwrap_or(false),
            edits,
        }
    }

    /// Its own keys: the rest, the screen's.
    pub fn key(&mut self, app: &App, key: &KeyEvent) -> (bool, Option<ViewerRequest>) {
        let does = viewer::does(&crate::keys::press(key), &self.standing(false));
        if let Some(finding) = self.finding.as_mut().filter(|_| does.is_none()) {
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
            match typed {
                _ if key.matches("backspace") => drop(finding.query.pop()),
                Some(typed) => finding.query.push(typed),
                None => return (false, None),
            }
            self.search(app);
            return (true, None);
        }
        let asked = match does {
            None => return (false, None),
            Some(Does::EndFind) => {
                self.finding = None;
                None
            }
            Some(Does::Step(forward)) => {
                self.step(app, forward);
                None
            }
            Some(Does::Width) => {
                self.readable = self.readable.map(|readable| !readable);
                None
            }
            Some(Does::Close) => Some(ViewerRequest::Close),
            Some(Does::ReadAgain) => Some(ViewerRequest::Read),
            Some(Does::Switch) => {
                self.source = !self.source;
                None
            }
            Some(Does::Edit) => Some(ViewerRequest::Edit(self.line_in_sight())),
            Some(Does::Scroll(scroll)) => {
                self.scroll_key(app, scroll);
                None
            }
        };
        (true, asked)
    }

    /// The line named where it shows, else the first shown.
    fn line_in_sight(&self) -> u32 {
        let State::Read(read) = &self.state else { return self.line.unwrap_or(1) };
        if let Some(preview) = self.active_preview() {
            return preview.line_in_sight(read);
        }
        let named = self.line.filter(|line| self.shown.contains(&(*line as usize).saturating_sub(1)));
        named.unwrap_or(u32::try_from(self.shown.start + 1).unwrap_or(u32::MAX))
    }

    fn scroll_key(&mut self, app: &App, scroll: Scroll) {
        let page = isize::try_from(self.body_rows()).unwrap_or(1).max(1);
        let by = match scroll {
            Scroll::Row(down) => Some(if down { 1 } else { -1 }),
            Scroll::Page(down) => Some(if down { page } else { -page }),
            Scroll::Start | Scroll::End => None,
        };
        match (self.active_preview(), by) {
            (Some(preview), Some(rows)) => drop(preview.scroll.scroll_by(0.0, rows as f64)),
            (None, Some(rows)) => self.scroll(app, rows),
            (Some(preview), None) if scroll == Scroll::Start => drop(preview.scroll.scroll_to(0.0, 0.0)),
            (Some(preview), None) => drop(preview.scroll.scroll_to_bottom()),
            (None, None) if scroll == Scroll::Start => self.top = Top::default(),
            (None, None) => self.top = self.last_top(app),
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
        finding.search(&read.file, self.top.line);
        self.bring_match(app);
    }

    /// Round to the first from the last, and to the last from the first.
    fn step(&mut self, app: &App, forward: bool) {
        let (Some(finding), State::Read(read)) = (&mut self.finding, &self.state) else { return };
        finding.step(&read.file, forward);
        self.bring_match(app);
    }

    /// Unless it shows already.
    fn bring_match(&mut self, app: &App) {
        let (Some(finding), State::Read(read)) = (&self.finding, &self.state) else { return };
        let Some(line) = finding.line(&read.file) else { return };
        // Wholly drawn: neither the first line, where its first rows are scrolled away, nor the last, which may be cut.
        let whole = (line > self.shown.start || self.top.row == 0) && line + 1 < self.shown.end;
        if !(self.shown.contains(&line) && whole) {
            self.bring(app, line);
        }
    }

    /// `heading` names the file, and its machine where that is another than the thread shown's, as the page's bar
    /// names a thread's; `status` stands in for what it says of the file, where its daemon cannot be reached. `edits`
    /// says whether the editor's key works.
    pub fn draw(
        &mut self,
        app: &App,
        heading: (&str, Option<&str>),
        status: Option<&str>,
        lit: bool,
        edits: bool,
        drawing: &PaneDrawFacts,
    ) {
        let (title, on) = heading;
        let theme = app.theme();
        let (fill, words) = if lit { (theme.highlight_bg, theme.highlight_fg) } else { (theme.surface, theme.muted) };
        let width = usize::from(self.room.width());
        let inside = width.saturating_sub(2);
        self.bar.bg(fill);
        let read = match &self.state {
            State::Reading => Read::Reading,
            State::Refused(_) => Read::Refused,
            State::Read(read) => Read::Lines(read.count()),
            State::Picture(LoadedPicture { size: (wide, high), .. }) => Read::Picture(*wide, *high),
        };
        let previewing = self.active_preview().is_some();
        let readable = previewing && *self.readable.get_or_insert(drawing.readable);
        let standing = self.standing(edits);
        let status = cut_end(app, &viewer::status(read, &standing, on, status), inside);
        let room = inside.saturating_sub(columns(app, &status) + usize::from(!status.is_empty()));
        self.title.fg(words).set_text(crate::fit::cut_start(app, title, room));
        self.status.fg(words).set_text(status);
        let [threads, find, next] =
            [Command::Threads, Command::Find, Command::NextPane].map(|command| drawing.key(command));
        self.lane.fit(self.room.size(), readable);
        self.lane.paint(&theme);
        let hints = viewer::hints(&standing, find, threads, next);
        let keys = self.named.row(app, hints, usize::from(self.lane.room.width()));
        self.keys.fg(theme.muted).set_text(keys);
        self.keys.height(u16::try_from(self.named.rows()).unwrap_or(u16::MAX));
        self.draw_finding(app, &theme, inside);
        self.rows.visible(!previewing);
        if let Some(preview) = &mut self.preview {
            preview.scroll.visible(previewing);
            if previewing && let (State::Read(read), Some(ticket)) = (&self.state, self.read) {
                let wheeled = self.wheeled.replace(0);
                if wheeled != 0 {
                    preview.scroll.scroll_by(0.0, wheeled as f64);
                }
                preview.show(app, &self.lane.room, read, ticket);
                return;
            }
        }
        self.draw_rows(app, &theme);
    }

    fn draw_finding(&self, app: &App, theme: &Theme, inside: usize) {
        let Some(finding) = &self.finding else {
            self.finding_line.visible(false);
            return;
        };
        let (count, none) = finding.count().map_or((String::new(), false), |(count, none)| (format!(" {count}"), none));
        let room = inside.saturating_sub(columns(app, "Find ") + columns(app, &count) + 1);
        let query = crate::fit::cut_start(app, &crate::fit::one_line(app, &finding.query), room);
        let spans = vec![
            Span::styled("Find ", Style::new().fg(theme.muted)),
            Span::styled(format!("{query}▏"), Style::new().fg(theme.foreground)),
            Span::styled(count, Style::new().fg(if none { theme.error } else { theme.muted })),
        ];
        self.finding_line.set_text(spans).visible(true);
    }

    fn draw_rows(&mut self, app: &App, theme: &Theme) {
        let wheeled = self.wheeled.replace(0);
        if wheeled != 0 {
            self.scroll(app, wheeled);
        }
        let inside = usize::from(self.room.width()).saturating_sub(2);
        let rows = self.body_rows();
        if let State::Picture(shown) = &mut self.state {
            shown.cells = app.session().cell_aspect();
            let [columns, rows] = [inside, rows].map(|cells| u16::try_from(cells.max(1)).unwrap_or(u16::MAX));
            shown.picture.reshape(Shape::Within { columns, rows });
            return;
        }
        let said = match &self.state {
            State::Reading => Some((viewer::READING.to_owned(), theme.muted)),
            State::Refused(why) => Some((why.clone(), theme.error)),
            State::Read(_) | State::Picture(_) => None,
        };
        if let Some((said, color)) = said {
            self.window = None;
            self.rows.clear();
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
        let mut numbers = Vec::new();
        let mut text = Vec::new();
        let mut mark = None;
        // Widening the pane can leave the first line with fewer rows than were scrolled past.
        if self.top.row > 0 {
            self.top.row = self.top.row.min(self.rows_of(app, read, self.top.line) - 1);
        }
        let area = SourceArea { read: self.read, width, rows };
        self.window.take_if(|window| window.area != area);
        let pressed_at = self.window.as_ref().and_then(|window| window.selection.show(app, self.top));
        self.window.take_if(|window| pressed_at.is_none() && window.origin != self.top);
        let anchor = pressed_at.unwrap_or(self.top);
        let (first, last) = (anchor.min(self.top), anchor.max(self.top));
        let distance =
            (first.line..last.line).map(|n| self.rows_of(app, read, n)).sum::<usize>() + last.row - first.row;
        let (pressed, offset) = if anchor < self.top { (0, distance) } else { (distance, 0) };
        let total = rows + distance;
        let (mut number, mut skip, mut left) = (first.line, first.row, total);
        self.shown = self.top.line..self.top.line;
        while left > 0 && number < read.count() {
            let line = read.line(number);
            let pieces = broken(app, &line, width);
            let count = (pieces.len() - skip).min(left);
            let start = pieces[..skip].iter().map(String::len).sum::<usize>();
            let end = start + pieces[skip..skip + count].iter().map(String::len).sum::<usize>();
            // Let the widget wrap the text. Only real line breaks belong in a copy.
            if left < total {
                text.push(Span::raw("\n"));
            }
            let row = total - left;
            let from = row.saturating_sub(offset);
            let to = (row + count).saturating_sub(offset).min(rows);
            if from < to {
                self.shown.end = number + 1;
                let here = marked == Some(number);
                if here {
                    mark = Some((from, to - from));
                }
                let mut label =
                    if skip == 0 && row >= offset { format!("{:>digits$}", number + 1) } else { String::new() };
                label.push_str(&"\n".repeat(to - from));
                let color = if here { theme.foreground } else { theme.muted };
                numbers.push(Span::styled(label, Style::new().fg(color)));
                text.extend(within(&self.marked_spans(&look, read, number), start..end));
            } else {
                text.push(Span::raw(line[start..end].to_owned()));
            }
            left -= count;
            (skip, number) = (0, number + 1);
        }
        let window = self
            .window
            .get_or_insert_with(|| SourceWindow::new(app, &self.rows, area, anchor, digits, &self.selecting));
        window.origin = anchor;
        window.gutter.set_text(numbers);
        // OpenTUI reapplies a selection at the cells where it began on set_text. Show those rows for the reset,
        // then scroll to the rows now under the pointer.
        window.text.fg(theme.foreground).scroll_to(0.0, pressed as f64).set_text(text).scroll_to(0.0, offset as f64);
        window.mark.visible(mark.is_some());
        if let Some((top, height)) = mark {
            window.mark.bg(theme.surface).position(Edge::Top, top).height(height);
        }
    }

    fn marked_spans(&self, look: &FindStyles, read: &LoadedFile, number: usize) -> Vec<Span<'static>> {
        let spans = read.colored(number);
        let Some(finding) = &self.finding else { return spans };
        let (ranges, active) = finding.in_line(&read.file, number);
        if ranges.is_empty() {
            return spans;
        }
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

/// Its find is its own, as the page's is the page's. A picture has none.
impl Feature for FilePane {
    fn available(&self, _: &App, command: Command, model: &Model) -> bool {
        command == Command::Find && model.shown().is_some() && !is_picture(&self.id.path())
    }

    fn run(&mut self, app: &App, command: Command, _: &mut dyn Context) {
        if command == Command::Find {
            self.find(app);
        }
    }

    /// The terminal says how large its cells are a moment after each resize, and a picture is fitted by it.
    fn refresh(&mut self, app: &App, _: &mut dyn Context) -> bool {
        matches!(&self.state, State::Picture(shown) if shown.cells != app.session().cell_aspect())
    }

    /// Only the latest request's answer is taken.
    fn heard(&mut self, app: &App, ticket: Ticket, _machine: Machine, answer: Answer, _: &mut dyn Context) {
        if self.asked != Some(ticket) {
            return;
        }
        let named = self.id.path();
        match answer {
            Answer::Response(Response::Files(FilesResponse::File(read))) => {
                self.answered(app, ticket, read.as_deref().map_err(String::as_str), &named);
            }
            Answer::Response(Response::Files(FilesResponse::Picture(read))) => {
                self.pictured(app, ticket, read.as_ref().map(|bytes| &*bytes.0).map_err(String::as_str), &named);
            }
            Answer::Response(_) => {}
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

    fn key(&mut self, app: &App, key: &KeyEvent, around: &mut PaneSurroundings) -> Keyed {
        let (took, asked) = FilePane::key(self, app, key);
        match asked {
            Some(ViewerRequest::Close) => {
                around.close();
                return Keyed::Took;
            }
            Some(ViewerRequest::Read) => self.read(app, around),
            Some(ViewerRequest::Edit(line)) => {
                if around.model().thread_shown().is_none() {
                    return Keyed::Took;
                }
                let target = Target::File { path: self.id.path(), line: Some(line) };
                around.queue(Ask::Follow { target, elsewhere: true });
            }
            None => {}
        }
        Keyed::of(took)
    }

    fn paste(&mut self, app: &App, text: &str, _: &mut PaneSurroundings) {
        FilePane::paste(self, app, text);
    }

    /// Its bar names the file from its thread's folder where it is inside it.
    fn draw(&mut self, app: &App, model: &Model, drawing: &PaneDrawFacts) {
        let path = self.id.path();
        let thread = self.thread(model).and_then(|thread| model.thread(thread));
        let title = thread.as_ref().map_or(path.as_str(), |thread| links::within(&thread.folder, &path));
        let on = self.id.by().map(|by| one_line(app, &model.machine_name(by.machine)));
        let edits = model.on() == Machine::HERE;
        let heading = (title, on.as_deref());
        FilePane::draw(self, app, heading, model.down(model.on()), model.has_keys(), edits, drawing);
    }

    /// What it was reading is no longer waited on.
    fn released(&mut self, around: &mut PaneSurroundings) {
        if let Some(asked) = self.asked.take() {
            around.stop_hearing(asked);
        }
    }
}

impl FilePane {
    /// The thread its file is read through, whose machine has it: the one beside the thread shown that it is known by,
    /// and else the thread shown.
    fn thread(&self, model: &Model) -> Option<ThreadAt> {
        self.id.by().or(model.shown())
    }

    pub fn read(&mut self, app: &App, cx: &mut dyn Context) {
        let model = cx.model();
        let Some(thread) = self.thread(&model) else { return };
        let up = model.up(thread.machine);
        if let Some(replaced) = self.asked.take() {
            cx.stop_hearing(replaced);
        }
        let path = self.id.path();
        let ask = |daemons: &mut Daemons| match is_picture(&path) {
            true => daemons.read_picture(thread, path),
            false => daemons.read_file(thread, path),
        };
        self.asked = up.then(|| ask(cx.daemons()).ok()).flatten();
        if let Some(asked) = self.asked {
            cx.hear(asked);
        }
        if self.asked.is_none() {
            self.not_read(app, if up { DROPPED } else { UNREACHED });
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::*;
    use lithium_protocol::ClientMessage;
    use lithium_protocol::request;

    #[test]
    fn scrolling_a_selection_in_an_unfocused_source_pane_copies_the_files_line_breaks() {
        use opentui::input::{
            MouseButton::Left,
            MouseEventKind::{Down, Drag, Up},
        };
        use std::cell::Cell;
        use std::rc::Rc;

        let mut thread = earlier();
        thread.items[1].text = "Read [Notes](./notes.md).".to_owned();
        let (app, _) = showing(160, 24, thread);
        crate::testing::shortcut(&app, "m l");
        app.press("enter");
        let passage = format!("**Start**\n\n{}\n{}End!", "long paragraph ".repeat(12), "another line\n".repeat(32));
        let file = format!("# Notes\nBefore {passage} after");
        app.proxy().send(replying(|asked| matches!(asked, ClientMessage::File(_)), Ok(file))).unwrap();
        settled(&app);
        app.press("p");
        crate::testing::shortcut(&app, "w j");
        let frame = settled(&app);
        let at = |frame: &str, word: &str| {
            frame
                .lines()
                .enumerate()
                .find_map(|(y, line)| {
                    let (before, _) = line.split_once(word)?;
                    Some((crate::fit::columns(&app, before) as u16, y as u16))
                })
                .unwrap()
        };
        let copied = Rc::new(Cell::new(String::new()));
        app.on_selection({
            let copied = copied.clone();
            move |cx, text| {
                cx.prevent_default();
                copied.set(text.to_owned());
            }
        });
        let (x, y) = at(&frame, "**Start**");
        app.mouse(Down(Left), x, y);
        app.mouse(Drag(Left), x, y + 1);
        for _ in passage.lines() {
            app.scroll(x, y + 1, true);
        }
        let (x, y) = at(&settled(&app), "! after");
        app.mouse(Up(Left), x, y);

        assert_eq!(copied.take(), passage);
    }

    /// The same path may name a file on each machine, and only the thread's own is the one it meant.
    #[test]
    fn a_file_is_read_on_the_machine_of_the_thread_that_names_it() {
        let mut thread = earlier();
        thread.items[1].text = "Changed `src/main.rs:3`.".to_owned();
        let start = thread_page(thread);
        let (app, machines, sent) = among(160, 24, start, &["mini"], |machines| machines.named("mini").unwrap());
        crate::testing::shortcut(&app, "m l");
        app.press("enter");

        let asked: Vec<_> = sent
            .borrow()
            .iter()
            .filter_map(|(machine, message)| match message {
                ClientMessage::File(request::File { path, .. }) => Some((Some(*machine), path.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(asked, [(machines.named("mini"), "/home/someone/project/src/main.rs".to_owned())]);
    }
}
