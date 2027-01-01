//! One of the thread's pull requests beside it, as the client library's [`PullRequestState`] knows it: what was read,
//! what it asks, what each key does and every word it says. Here it is drawn in two faces: the pull request summarized,
//! and its changes as GitHub gives them, drawn as the changes pane draws a thread's.

use crate::actions::Line as Row;
use crate::click::{Clicks, PointerAction, RowClick};
use crate::companions::{self, CompanionPane, PaneDrawFacts};
use crate::confirm::Confirm;
use crate::conversation::said_colors;
use crate::dialogs::DialogOpen;
use crate::diff_view::DiffView;
use crate::feature::{Answer, Ask, Context, Feature, Keyed, Model};
use crate::fit::{columns, cut_end, one_line};
use crate::frame::Room;
use crate::keys::{key_named, press};
use crate::keys_line::KeysLine;
use crate::large;
use crate::picture::{self, Picture, Pictures, Shape};
use crate::theme::{self, Themed, toned};
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::data::{Diff, PullRequestAct, PullRequestActOutcome, PullRequestDetail, PullRequestLink};
use lithium_client::keys::{Hint, Reach};
use lithium_client::link::{DROPPED, UNREACHED};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::panes::PullRequestId;
use lithium_client::pictures::Hung;
use lithium_client::pull_request::prose::{Block, Prose};
use lithium_client::pull_request::words::{self, Run};
use lithium_client::pull_request::{
    self as shared, ChangesRead, Face, Prompt, PullRequestState, Readings, Request, Scrolled,
};
use lithium_client::response::Response;
use lithium_client::response::pull_request::{DiffPage, PullRequestResponse};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;

pub use shared::IDLE_AFTER;

/// The rows of a box being written in, as the Git actions' commit message has.
const WRITING_ROWS: u16 = 5;

/// Left of each discussion, where the marked review thread's bar goes.
const MARGIN: u16 = 2;

pub struct PullRequestPane {
    pub view: View,
    state: PullRequestState,
    bar: View,
    title: Text,
    status: Text,
    scroll: ScrollBox,
    pictures: Pictures,
    embedded: Vec<Picture>,
    images: Window<usize>,
    column: View,
    changes: DiffView,
    /// What the user is asked to confirm, or writes, above the keys.
    ask: View,
    writing_box: View,
    writing: Textarea,
    /// How the last act went, or that it runs.
    said_text: Text,
    keys: Text,
    pub named: KeysLine,
    room: Room,
    /// The buttons of the confirmation it asks.
    confirm: Option<Confirm>,
    /// The act sent and not yet answered.
    acting: Option<Ticket>,
    /// The review threads drawn, in the order drawn.
    threads: Vec<(String, View)>,
    /// Clicks on how much it changes, on the review threads, and on the ways of merging.
    size: Window,
    discussions: Window<String>,
    choices: Window<usize>,
    asked: Option<Ticket>,
    /// What the body was last built from, so that it is built again only when that changes.
    built: Option<BuildInputs>,
    /// The latest request for its changes.
    changes_asked: Option<Ticket>,
    /// The request for the page of its files after those read.
    more_asked: Option<Ticket>,
    /// Whether it is among the panes, rather than kept closed, when it reads nothing.
    among: bool,
    /// What it last drew of the thread shown.
    drawn: Held,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PullRequestPaneRequest {
    /// The pull request, and its changes if they have been read.
    Read,
    /// Its changes, shown for the first time.
    Changes,
    Images,
    Close,
    Act(PullRequestAct),
}

/// What the thread shown holds of the pull request, which the pane draws besides its own reading.
#[derive(Default, PartialEq)]
struct Held {
    thread: Option<ThreadAt>,
    readings: Readings,
    watch: Option<bool>,
}

#[derive(Clone, PartialEq)]
struct BuildInputs {
    read: Option<PullRequestDetail>,
    failed: Option<String>,
    all: bool,
    width: u16,
    theme: Theme,
    /// Its ages are counted from it, in minutes.
    minute: u64,
}

impl PullRequestPane {
    pub fn has_input(&self) -> bool {
        self.state.has_input(&self.writing.text())
    }

    pub fn new(app: &App, id: PullRequestId, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let bar =
            View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).height(1).child(&title).child(&status);
        let column = View::new(app).column().gap(1).padding_x(1);
        let scroll = ScrollBox::new(app).grow(1.0).focusable(false);
        clicks.selecting.scroll_box(&scroll);
        scroll.add(&column);
        let room = Room::new(0, 0);
        let changes = DiffView::new(app, &room, &named, clicks);
        changes.view.visible(false);
        let ask = View::new(app).column().padding_x(1).visible(false);
        let writing = crate::keys::multiline(app).bind("alt+enter", EditorAction::Newline);
        let writing_box = View::new(app)
            .border(BorderStyle::Rounded)
            .padding_x(1)
            .height(WRITING_ROWS)
            .child(&writing)
            .visible(false);
        let said_text = Text::new(app, "").wrap(WrapMode::Word).padding_x(1).visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        named.clicked_in(&keys);
        let view = View::new(app)
            .column()
            .child(&bar)
            .child(&scroll)
            .child(&changes.view)
            .child(&said_text)
            .child(&ask)
            .child(&writing_box)
            .child(&keys)
            .visible(false);
        Self {
            view,
            state: PullRequestState::new(id),
            bar,
            title,
            status,
            pictures: Pictures::new({
                let scroll = scroll.clone();
                move || scroll.rect()
            }),
            embedded: Vec::new(),
            images: Window::new(clicks),
            scroll,
            column,
            changes,
            ask,
            writing_box,
            writing,
            said_text,
            keys,
            named,
            room,
            confirm: None,
            acting: None,
            threads: Vec::new(),
            size: Window::new(clicks),
            discussions: Window::new(clicks),
            choices: Window::new(clicks),
            asked: None,
            built: None,
            changes_asked: None,
            more_asked: None,
            among: false,
            drawn: Held::default(),
        }
    }

    /// `None` for a read the daemon could not be sent.
    pub fn ask(&mut self, ticket: Option<Ticket>, now: u64) {
        self.asked = ticket;
        self.state.asked(now);
    }

    /// Only the latest request's answer is taken, which then says whether to read the changes again.
    pub fn answered(&mut self, app: &App, ticket: Ticket, said: Result<&PullRequestDetail, &str>) -> bool {
        if self.asked != Some(ticket) {
            return false;
        }
        self.asked = None;
        let again = self.state.answered(said, &|text| one_line(app, text));
        if self.state.prompt().is_none() {
            self.confirm = None;
        }
        again
    }

    /// The file chosen stays chosen by its path if the answer still has it. `None` for a read the daemon could not be
    /// sent.
    pub fn ask_changes(&mut self, ticket: Option<Ticket>) {
        (self.changes_asked, self.more_asked) = (ticket, None);
        self.state.reading_changes();
        self.changes.laid_again();
    }

    pub fn ask_more(&mut self, ticket: Ticket) {
        self.more_asked = Some(ticket);
        self.state.reading_more();
    }

    /// Only the latest request's first answer is taken, and after it only the answer to the page it left to ask for.
    pub fn changes_answered(&mut self, app: &App, ticket: Ticket, said: Result<(&Diff, Option<u32>), &str>) -> bool {
        let read = match ticket {
            ticket if self.changes_asked == Some(ticket) => ChangesRead::First,
            ticket if self.more_asked == Some(ticket) => ChangesRead::More,
            _ => return false,
        };
        let taken = self.state.changes_answered(read, said, |text| one_line(app, text));
        if taken {
            self.more_asked = None;
            if read == ChangesRead::First {
                self.changes.laid_again();
            }
        }
        taken
    }

    /// Those asked for last got no answer, whether the first of its changes or the files after those read.
    pub fn changes_unanswered(&mut self, app: &App, why: &str) {
        self.more_asked = None;
        self.state.changes_unanswered(why, |text| one_line(app, text));
    }

    pub fn unanswered(&mut self, app: &App, why: &str) {
        self.asked = None;
        self.state.unanswered(why, &|text| one_line(app, text));
    }

    /// Whether it is time to read it again by itself.
    pub fn due(&self, now: u64) -> bool {
        self.state.due(now)
    }

    /// Whether it was read too long ago to be left as it is when the user comes back.
    pub fn stale(&self, now: u64) -> bool {
        self.state.stale(now)
    }

    /// Its own keys: the rest, the screen's, but for those a box being written in takes, which the `bool` says are
    /// not taken. `watch` is whether the thread's agent watches it, where the thread can say; `None` where it cannot.
    pub fn key(&mut self, app: &App, key: &KeyEvent, watch: Option<bool>) -> (bool, Option<PullRequestPaneRequest>) {
        let confirming = matches!(self.state.prompt(), Some(Prompt::Merge { confirming: true, .. } | Prompt::Close));
        if confirming {
            return self.confirm_key(app, key);
        }
        let text = if self.state.writes() { self.writing.text() } else { String::new() };
        let pressed = self.state.key(&press(key), watch, &text);
        if !pressed.took && self.state.face() == Face::Changes && self.state.prompt().is_none() {
            return (self.changes.key(app, &mut self.state.diff, key), None);
        }
        if let Some(scrolled) = pressed.scroll {
            self.scroll_to(scrolled);
        }
        if let Some(view) = pressed.reveal.and_then(|id| self.threads.iter().find(|(drawn, _)| *drawn == id)) {
            self.scroll.scroll_into_view(&view.1);
        }
        let asked = match pressed.asks {
            None => None,
            Some(Request::Read) => Some(PullRequestPaneRequest::Read),
            Some(Request::Changes) => Some(PullRequestPaneRequest::Changes),
            Some(Request::Images) => Some(PullRequestPaneRequest::Images),
            Some(Request::Close) => Some(PullRequestPaneRequest::Close),
            Some(Request::Confirm) => {
                self.confirm = self
                    .state
                    .confirming(&|text| one_line(app, text))
                    .map(|asked| Confirm::new(asked.choices[0], asked.choices[1]));
                None
            }
            Some(Request::Write(text)) => {
                self.writing.set_text(&text);
                self.writing.placeholder(self.state.placeholder());
                // A widget hidden takes no keyboard.
                self.writing_box.visible(true);
                self.focus(app);
                None
            }
            Some(Request::StopWriting) => {
                app.blur();
                None
            }
            Some(Request::Act(act)) => {
                // The box loses the keyboard while it posts, since a post clears it.
                if matches!(act, PullRequestAct::Comment { .. } | PullRequestAct::Reply { .. }) {
                    app.blur();
                }
                Some(PullRequestPaneRequest::Act(act))
            }
        };
        (pressed.took, asked)
    }

    /// The confirmation's buttons take its keys, while nothing is being done.
    fn confirm_key(&mut self, app: &App, key: &KeyEvent) -> (bool, Option<PullRequestPaneRequest>) {
        let busy = self.state.is_acting();
        let Some(confirm) = self.confirm.as_mut().filter(|_| !busy) else { return (!key.matches("ctrl+c"), None) };
        let go = match confirm.key(key) {
            Some(1) => self.state.confirming(&|text| one_line(app, text)).map(|asked| asked.act),
            Some(_) => None,
            None => return (true, None),
        };
        self.confirm = None;
        (true, self.state.confirmed(go).map(PullRequestPaneRequest::Act))
    }

    /// Gives the box being written in the keyboard, where there is one and it is not posting.
    pub fn focus(&self, app: &App) {
        if self.state.writes() && !self.state.is_acting() {
            app.blur();
            self.writing.focus();
        }
    }

    /// The act was sent, `None` where the daemon could not be sent it.
    pub fn acting(&mut self, app: &App, ticket: Option<Ticket>, act: PullRequestAct) {
        self.state.acting(act, ticket.is_some(), &|text| one_line(app, text));
        self.acting = ticket;
    }

    /// Whether it was this pane's act that answered.
    pub fn acted(&mut self, app: &App, ticket: Ticket, said: Result<&PullRequestActOutcome, &str>) -> bool {
        if self.acting.take_if(|acting| *acting == ticket).is_none() {
            return false;
        }
        if self.state.acted(said, &|text| one_line(app, text)) {
            self.writing.set_text("");
        }
        true
    }

    /// How much it changes clicked shows the changes, as C does; a review thread clicked is marked; a way of merging
    /// clicked is chosen, as Enter chooses it.
    pub fn point(&mut self, app: &App, row: RowClick) -> Option<PointerAction> {
        if let Some(chosen) = self.choices.pointed(row)
            && self.state.choose_method(chosen)
        {
            self.confirm = self
                .state
                .confirming(&|text| one_line(app, text))
                .map(|asked| Confirm::new(asked.choices[0], asked.choices[1]));
            return Some(PointerAction::Marked);
        }
        match self.state.face() {
            // The key is the pane's only while it asks nothing: a box being written in would take it as text.
            Face::Summary if self.size.pointed(row).is_some() => {
                key_named("c").filter(|_| self.state.prompt().is_none()).map(PointerAction::Press)
            }
            Face::Summary => {
                self.state.mark(self.discussions.pointed(row)?);
                Some(PointerAction::Marked)
            }
            Face::Changes => self.changes.point(&mut self.state.diff, row),
        }
    }

    fn scroll_to(&self, scrolled: Scrolled) {
        let rows = f64::from(self.scroll.rect().height.max(1.0));
        let page = (rows - 2.0).max(1.0);
        match scrolled {
            Scrolled::PageUp => drop(self.scroll.scroll_by(0.0, -page)),
            Scrolled::PageDown => drop(self.scroll.scroll_by(0.0, page)),
            Scrolled::Up => drop(self.scroll.scroll_by(0.0, -1.0)),
            Scrolled::Down => drop(self.scroll.scroll_by(0.0, 1.0)),
            Scrolled::Top => drop(self.scroll.scroll_to(0.0, 0.0)),
            Scrolled::Bottom => drop(self.scroll.scroll_to_bottom()),
        }
    }

    fn scrolls(&self) -> bool {
        self.scroll.content_view().rect().height > self.scroll.rect().height
    }

    pub fn draw(&mut self, app: &App, around: PullRequestSurroundings) {
        let PullRequestSurroundings { title, status, lit, now, watch, lines } = around;
        let theme = app.theme();
        let (fill, words) = if lit { (theme.highlight_bg, theme.highlight_fg) } else { (theme.surface, theme.muted) };
        let (width, _) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        self.bar.bg(fill);
        let status = cut_end(app, status, inside);
        let room = inside.saturating_sub(columns(app, &status) + usize::from(!status.is_empty()));
        self.title.fg(words).set_text(cut_end(app, title, room));
        self.status.fg(words).set_text(status);
        let face = self.state.face();
        self.scroll.visible(face == Face::Summary);
        self.changes.view.visible(face == Face::Changes);
        self.draw_asking(app, inside);
        self.draw_said(app);
        if face == Face::Summary {
            self.draw_body(app, theme, width, now, lines);
        }
        let keys = match (face, self.state.prompt(), &self.confirm) {
            (_, Some(Prompt::Merge { confirming: true, methods, .. }), Some(choice)) => choice.draw_apart(
                app,
                &self.named,
                usize::from(width),
                usize::from(self.room.height()).saturating_sub(3 + methods.len()),
            ),
            (_, Some(Prompt::Close), Some(choice)) => choice.draw_apart(
                app,
                &self.named,
                usize::from(width),
                usize::from(self.room.height()).saturating_sub(3),
            ),
            (Face::Summary, None, _) => {
                self.named.row(app, self.state.hints(watch, self.scrolls()), usize::from(width))
            }
            (_, Some(_), _) => self.named.row(app, self.state.hints(watch, false), usize::from(width)),
            (Face::Changes, None, _) => {
                self.changes.keys_line(app, &self.state.diff, |wide, scrolls| self.state.changes_hints(wide, scrolls))
            }
        };
        self.keys.fg(theme.muted).set_text(keys);
        self.keys.height(u16::try_from(self.named.rows()).unwrap_or(u16::MAX));
        if face == Face::Changes {
            self.changes.draw(app, &self.state.diff);
        }
    }

    /// The review threads it builds, and the mark left on one still there, are what sets the available actions.
    fn draw_body(&mut self, app: &App, theme: Theme, width: u16, now: u64, lines: Option<(u64, u64)>) {
        theme::scrollbars(&self.scroll, &theme);
        // Draw the same totals as thread details while the rest of a new reading is still on its way.
        let mut read = self.state.read().cloned();
        if let (Some(read), Some((added, removed))) = (&mut read, lines) {
            (read.additions, read.deletions) = (added, removed);
        }
        let (failed, all) = (self.state.failed().map(str::to_owned), self.state.all());
        let built = BuildInputs { read, failed, all, width, theme, minute: now / 60 };
        if self.built.as_ref() != Some(&built) {
            let inside = usize::from(width).saturating_sub(3);
            self.images.afresh();
            self.embedded.clear();
            let mut pen = Pen {
                app,
                theme: &theme,
                inside,
                now,
                size: &self.size,
                prose: &self.state.prose,
                pictures: &mut self.pictures,
                embedded: &mut self.embedded,
                images: &self.images,
            };
            self.column.clear();
            self.threads.clear();
            self.size.afresh();
            for widget in pen.body(&built, &mut self.threads) {
                self.column.add(&widget);
            }
            self.discussions.afresh();
            for (id, view) in &self.threads {
                self.discussions.row(view, id.clone());
            }
            self.built = Some(built);
        }
        // The bar takes the place of a column of the margin, so that marking moves nothing.
        for (id, view) in &self.threads {
            match self.state.marked() == Some(id.as_str()) {
                true => view.border_sides(Sides::LEFT).border_color(theme.accent).padding_edge(Edge::Left, MARGIN - 1),
                false => view.border_sides(Sides::NONE).padding_edge(Edge::Left, MARGIN),
            };
        }
    }

    fn draw_asking(&mut self, app: &App, inside: usize) {
        let theme = app.theme();
        let line = |text: &str| one_line(app, text);
        let title = self.state.writing_title(&line);
        self.writing_box.visible(title.is_some()).border_color(theme.border);
        self.writing.in_theme(&theme);
        if let Some(title) = title {
            self.writing_box.title(cut_end(app, &title, inside.saturating_sub(2)));
        }
        self.ask.clear();
        self.choices.afresh();
        let rows = match (self.state.prompt(), self.state.read()) {
            (Some(Prompt::Merge { methods, at, .. }), Some(read)) => {
                let question = words::merge_question(read, &line);
                let mut rows = vec![Row::text(cut_end(app, &question, inside), theme.warning)];
                for (index, method) in methods.iter().enumerate() {
                    let mark = if index == *at { "›" } else { " " };
                    let row = Row::text(format!("{mark} {}", words::method(*method)), theme.foreground);
                    rows.push(row.marked(index).chosen(index == *at));
                }
                rows
            }
            (Some(Prompt::Close), _) => {
                let question = self.state.confirming(&line).map(|asked| asked.question).unwrap_or_default();
                vec![Row::text(cut_end(app, &question, inside), theme.warning)]
            }
            _ => Vec::new(),
        };
        self.ask.visible(!rows.is_empty());
        for row in rows {
            self.ask.add(&row.show(app, &self.choices));
        }
    }

    fn draw_said(&self, app: &App) {
        let theme = app.theme();
        let said = self.state.said();
        self.said_text.visible(said.is_some());
        let Some(said) = said else { return };
        self.said_text.fg(toned(&theme, said.tone)).set_text(said.words.as_str());
    }
}

/// What the pane draws with, of what is around it.
pub struct PullRequestSurroundings<'a> {
    pub lines: Option<(u64, u64)>,
    pub title: &'a str,
    pub status: &'a str,
    pub lit: bool,
    /// In seconds since the Unix epoch.
    pub now: u64,
    /// As [`PullRequestPane::key`] takes it.
    pub watch: Option<bool>,
}

struct Pen<'a> {
    app: &'a App,
    theme: &'a Theme,
    /// Columns the body has inside its margins.
    inside: usize,
    now: u64,
    /// Takes the clicks on how much it changes.
    size: &'a Window,
    prose: &'a Prose,
    pictures: &'a mut Pictures,
    embedded: &'a mut Vec<Picture>,
    images: &'a Window<usize>,
}

type Line = Vec<Span<'static>>;

pub(crate) fn line_counts(added: u64, removed: u64, theme: &Theme) -> [Span<'static>; 3] {
    let (colors, (added, removed)) = (theme::diff(theme), lithium_client::details::lines(added, removed));
    [added.fg(colors.added_sign), " ".into(), removed.fg(colors.removed_sign)]
}

impl Pen<'_> {
    fn line(&self) -> impl Fn(&str) -> String + '_ {
        |text| one_line(self.app, text)
    }

    fn spans(&self, runs: Vec<Run>) -> Line {
        let span = |run: Run| {
            let span = run.text.fg(toned(self.theme, run.tone));
            if run.bold { span.bold() } else { span }
        };
        runs.into_iter().map(span).collect()
    }

    /// Each review thread drawn goes into `threads`, in the order drawn.
    fn body(&mut self, built: &BuildInputs, threads: &mut Vec<(String, View)>) -> Vec<View> {
        let failed =
            built.failed.as_deref().map(|failed| self.lines(vec![vec![failed.to_owned().fg(self.theme.error)]]));
        let Some(read) = &built.read else {
            let reading = vec![vec![words::READING.fg(self.theme.muted)]];
            return vec![failed.unwrap_or_else(|| self.lines(reading))];
        };
        let mut body: Vec<View> = failed.into_iter().collect();
        body.push(self.head(read));
        body.push(self.lines(self.facts(read)));
        let description = self.markdown(&self.prose.description, self.inside);
        body.push(self.section(words::DESCRIPTION, None, vec![description]));
        body.push(self.section(words::CHECKS, None, vec![self.lines(self.checks(read))]));
        body.push(self.comments(read, built.all, threads));
        body
    }

    /// Its standing, who opened it, when it last changed, where it merges, and how much it changes. A click on that
    /// last shows the changes.
    fn head(&self, read: &PullRequestDetail) -> View {
        let theme = self.theme;
        let first = self.spans(words::head(read, self.now, &self.line()));
        let branches = words::branches(read, &self.line());
        let mut size = vec![format!("{}  ", words::files(read)).fg(theme.muted)];
        size.extend(line_counts(read.additions, read.deletions, theme));
        let said = self.lines(vec![first, vec![cut_end(self.app, &branches, self.inside).fg(theme.muted)]]);
        let size = Text::new(self.app, "").wrap(WrapMode::Word).set_text(size);
        self.size.row(&size, ());
        // In a row it is only as wide as what it says, so that a click on the empty cells beside it is not one on it.
        let sized = View::new(self.app).row().child(&size);
        View::new(self.app).column().child(&said).child(&sized)
    }

    /// The checks as one, the reviewers, and the labels.
    fn facts(&self, read: &PullRequestDetail) -> Vec<Line> {
        let fact = |(name, said): (&str, Vec<Run>)| {
            [format!("{name:<10} ").fg(self.theme.muted)].into_iter().chain(self.spans(said)).collect()
        };
        words::facts(read, &self.line()).into_iter().map(fact).collect()
    }

    fn checks(&self, read: &PullRequestDetail) -> Vec<Line> {
        let theme = self.theme;
        if read.checks.is_empty() {
            return vec![vec![words::NO_CHECKS.fg(theme.muted)]];
        }
        let row = |check: &lithium_client::data::PullRequestCheck| {
            let (mark, said, tone) = words::check(check.status);
            let color = toned(theme, tone);
            let room = self.inside.saturating_sub(columns(self.app, said) + 3);
            let name = cut_end(self.app, &one_line(self.app, &check.name), room);
            let gap = self.inside.saturating_sub(columns(self.app, &name) + columns(self.app, said) + 2);
            vec![format!("{mark} ").fg(color), name.fg(theme.foreground), " ".repeat(gap).into(), said.fg(color)]
        };
        read.checks.iter().map(row).collect()
    }

    /// Newest first, leaving out bots' remarks that give no verdict and what is finished until asked for `all`.
    fn comments(&mut self, read: &PullRequestDetail, all: bool, threads: &mut Vec<(String, View)>) -> View {
        let theme = self.theme;
        let said = words::comments(read, all);
        let hidden = said.hidden.map(|hidden| hidden.fg(theme.muted));
        let mut parts = Vec::new();
        if read.discussions_cut {
            parts.push(self.lines(vec![vec![words::CUT.fg(theme.warning)]]));
        }
        if let Some(none) = said.none {
            parts.push(self.lines(vec![vec![none.fg(theme.muted)]]));
        }
        for (at, discussion) in shared::shown(read, all).enumerate() {
            let view = self.discussion(discussion, at);
            threads.extend(discussion.id.clone().map(|id| (id, view.clone())));
            parts.push(view);
        }
        self.section(&said.heading, hidden, parts)
    }

    fn discussion(&mut self, discussion: &lithium_client::data::Discussion, index: usize) -> View {
        let app = self.app;
        let view = View::new(app).column().border(BorderStyle::Heavy).border_sides(Sides::NONE);
        view.padding_edge(Edge::Left, MARGIN);
        for (at, remark) in discussion.remarks.iter().enumerate() {
            let remark_view = View::new(app).column().padding_edge(Edge::Left, if at == 0 { 0 } else { 2 });
            let head = self.spans(words::remark_head(discussion, at, self.now, &self.line()));
            remark_view.add(&self.lines(vec![head]));
            if !remark.body.trim().is_empty() {
                let room = self.inside.saturating_sub(usize::from(MARGIN) + if at == 0 { 2 } else { 4 });
                let body = self.markdown(&self.prose.remarks[&(index, at)], room);
                remark_view.add(&View::new(app).padding_edge(Edge::Left, 2).child(&body));
            }
            view.add(&remark_view);
        }
        if discussion.more {
            let more = vec![vec![format!("  {}", words::MORE_REPLIES).fg(self.theme.muted)]];
            view.add(&self.lines(more));
        }
        view
    }

    fn section(&self, name: &str, right: Option<Span<'static>>, parts: Vec<View>) -> View {
        let theme = self.theme;
        let view = View::new(self.app).column().gap(1);
        let beside = right.as_ref().map_or(0, |right| columns(self.app, &right.content) + 1);
        let name = cut_end(self.app, name, self.inside.saturating_sub(beside));
        let gap = self.inside.saturating_sub(columns(self.app, &name) + beside);
        let mut heading: Line = vec![name.fg(theme.foreground).bold()];
        heading.extend(right.into_iter().flat_map(|right| [" ".repeat(gap + 1).into(), right]));
        view.add(&self.lines(vec![heading]));
        for part in parts {
            view.add(&part);
        }
        view
    }

    fn markdown(&mut self, blocks: &[Block], room: usize) -> View {
        let view = View::new(self.app).column().gap(1);
        for block in blocks {
            match block {
                Block::Markdown(index) => {
                    let markdown = Markdown::new(self.app).syntax_theme(theme::syntax());
                    markdown.colors(said_colors(self.theme));
                    markdown.set_markdown(&self.prose.text[*index]);
                    view.add(&markdown);
                }
                Block::Image(index) => {
                    let (source, label) = &self.prose.images[*index];
                    let shape = picture::shape(Hung::Said, self.app, 1, room);
                    let image = self.pictures.add(self.app, source.clone(), &one_line(self.app, label), shape);
                    self.images.row(image.view(), *index);
                    view.add(image.view());
                    self.embedded.push(image);
                }
                Block::Row(cells) => {
                    let row = View::new(self.app).row().column_gap(1).align_items(Align::Start);
                    let width = (room.saturating_add(1) / cells.len().max(1)).saturating_sub(1).max(1);
                    for cell in cells {
                        row.add(&self.markdown(cell, width).width(width as u16));
                    }
                    view.add(&row);
                }
            }
        }
        view
    }

    fn lines(&self, lines: Vec<Line>) -> View {
        let parted: Span<'static> = "\n".into();
        let text = Text::new(self.app, "").wrap(WrapMode::Word).set_text(lines.join(&parted));
        View::new(self.app).child(&text)
    }
}

impl CompanionPane for PullRequestPane {
    fn view(&self) -> &View {
        &self.view
    }

    fn room(&self) -> &Room {
        &self.room
    }

    fn keys(&self) -> Vec<Hint> {
        self.named.all()
    }

    fn kind(&self) -> Reach {
        Reach::PULL_REQUEST
    }

    fn holds_keys(&self) -> bool {
        self.state.holds_keys()
    }

    /// Read anew as it opens, it draws what the thread holds then.
    fn engaged(&mut self, app: &App, around: &mut companions::PaneSurroundings) {
        self.among = true;
        self.drawn = self.held(&around.model());
        self.state.opened(self.drawn.readings.clone());
        self.read_again(app, around);
    }

    fn focus(&self, app: &App) {
        PullRequestPane::focus(self, app);
    }

    fn key(&mut self, app: &App, key: &KeyEvent, around: &mut companions::PaneSurroundings) -> Keyed {
        let watch = self.watch(&around.model());
        let (took, asked) = PullRequestPane::key(self, app, key, watch);
        match asked {
            Some(PullRequestPaneRequest::Read) => {
                self.pictures.retry(app);
                self.read_again(app, around);
            }
            Some(PullRequestPaneRequest::Changes) => self.read_changes(app, None, around),
            Some(PullRequestPaneRequest::Images) => self.enlarge(app, 0, around),
            Some(PullRequestPaneRequest::Close) => {
                around.close();
                return Keyed::Took;
            }
            Some(PullRequestPaneRequest::Act(act)) => self.act(app, act, around),
            None => self.read_more(app, around),
        }
        Keyed::of(took)
    }

    fn point(&mut self, app: &App, row: RowClick, around: &mut companions::PaneSurroundings) -> Option<PointerAction> {
        if self.state.face() == Face::Summary
            && let Some(index) = self.images.pointed(row)
        {
            self.enlarge(app, index, around);
            return Some(PointerAction::Marked);
        }
        let pointed = PullRequestPane::point(self, app, row);
        self.read_more(app, around);
        pointed
    }

    /// Its bar names it as the details do, and says how it stands as last read.
    fn draw(&mut self, app: &App, model: &Model, _drawing: &PaneDrawFacts) {
        let lit = model.has_keys();
        // Until it is read, what the daemon last synced of it stands in.
        let thread = model.thread_shown();
        let id = self.state.id();
        let linked = thread.as_ref().and_then(|thread| id.in_thread(thread));
        let synced = linked.and_then(|link| link.snapshot.as_ref());
        let lines = synced.and_then(|snapshot| snapshot.lines).map(|lines| (lines.added, lines.removed));
        let line = |text: &str| one_line(app, text);
        let title = self.state.title().or_else(|| synced.map(|snapshot| snapshot.title.as_str()));
        let title = words::bar_title(id.number(), title, &line);
        let standing = self.state.standing().or(linked.and_then(PullRequestLink::standing));
        drop(thread);
        let status = words::bar_status(model.down(model.on()), self.state.changes_status(), standing);
        let (now, watch) = (model.now(), self.watch(model));
        PullRequestPane::draw(
            self,
            app,
            PullRequestSurroundings { title: &title, status: &status, lit, now, watch, lines },
        );
    }

    /// Kept closed, it waits only on its act, whose answer shows once it opens again, and reads again then.
    fn released(&mut self, around: &mut companions::PaneSurroundings) {
        self.among = false;
        self.state.released(&self.writing.text());
        self.built = None;
        self.column.clear();
        self.threads.clear();
        self.embedded.clear();
        self.pictures.release(around);
        if self.state.prompt().is_none() {
            self.confirm = None;
        }
        let reads = [self.asked.take(), self.changes_asked.take(), self.more_asked.take()];
        for asked in reads.into_iter().flatten() {
            around.stop_hearing(asked);
        }
    }

    fn reconnected(&mut self, app: &App, around: &mut companions::PaneSurroundings) {
        self.pictures.clear(app);
        self.read_again(app, around);
    }
}

impl Feature for PullRequestPane {
    /// The daemon reads it apart from the pane, and the pane reads it again where the daemon's reading says what its own
    /// does not; and its pane offers to start or stop the watch by how the thread holds it.
    fn refresh(&mut self, app: &App, cx: &mut dyn Context) -> bool {
        let held = self.held(&cx.model());
        if self.among
            && let Some(thread) = held.thread
        {
            self.pictures.ask(app, thread, cx);
        }
        if self.state.weigh(&held.readings, self.asked.is_some()) {
            self.read(app, cx);
        }
        if held == self.drawn {
            return false;
        }
        self.drawn = held;
        true
    }

    /// Each part takes only the answer to its own latest request.
    fn heard(&mut self, app: &App, ticket: Ticket, _machine: Machine, answer: Answer, cx: &mut dyn Context) {
        if self.pictures.answered(app, ticket, &answer) {
            return;
        }
        let response = match answer {
            Answer::Response(Response::PullRequest(response)) => response,
            Answer::Response(_) => return,
            Answer::Dropped => return self.dropped(app, ticket, cx),
        };
        match response {
            PullRequestResponse::Detail(read) => {
                self.read_answered(app, ticket, read.as_deref().map_err(String::as_str), cx)
            }
            PullRequestResponse::Diff(read) => {
                let read = read.as_ref().map(|DiffPage { diff, more }| (diff, *more)).map_err(String::as_str);
                self.changes_read(app, ticket, read, cx);
            }
            PullRequestResponse::Acted(acted) => {
                self.acted_heard(app, ticket, acted.as_ref().map_err(String::as_str), cx)
            }
        }
    }
}

impl PullRequestPane {
    fn enlarge(&mut self, app: &App, at: usize, cx: &mut dyn Context) {
        let pictures = self
            .state
            .prose
            .images
            .iter()
            .map(|(source, label)| self.pictures.apart(app, source.clone(), &one_line(app, label), Shape::whole(app)))
            .collect();
        cx.queue(Ask::OpenDialog(DialogOpen::Large(large::Set { pictures, at }, None)));
    }

    pub fn read(&mut self, app: &App, cx: &mut dyn Context) {
        let model = cx.model();
        let Some(thread) = model.shown().filter(|thread| model.up(thread.machine)) else { return };
        let now = model.now();
        if let Some(replaced) = self.asked.take() {
            cx.stop_hearing(replaced);
        }
        let ticket = cx.daemons().read_pull_request(self.state.id().at(thread)).ok();
        if let Some(ticket) = ticket {
            cx.hear(ticket);
        }
        self.ask(ticket, now);
        if ticket.is_none() {
            self.unanswered(app, DROPPED);
        }
    }

    /// Its changes are read again too, once they have shown.
    fn read_again(&mut self, app: &App, cx: &mut dyn Context) {
        let changes = self.state.reads_changes();
        self.read(app, cx);
        if changes {
            self.read_changes(app, None, cx);
        }
    }

    /// Where its changes come a page at a time and the user has come near the last file read.
    fn read_more(&mut self, app: &App, cx: &mut dyn Context) {
        if let Some(page) = self.state.wants_more() {
            self.read_changes(app, Some(page), cx);
        }
    }

    fn read_changes(&mut self, app: &App, page: Option<u32>, cx: &mut dyn Context) {
        let model = cx.model();
        let Some(thread) = model.shown() else { return };
        let up = model.up(thread.machine);
        // Asked from the first page, they are read anew, and what was asked of them before is no longer waited on.
        if page.is_none() {
            let replaced = [self.changes_asked.take(), self.more_asked.take()];
            for asked in replaced.into_iter().flatten() {
                cx.stop_hearing(asked);
            }
        }
        let at = self.state.id().at(thread);
        let ticket = up.then(|| cx.daemons().read_pull_request_diff(at, page).ok()).flatten();
        if let Some(ticket) = ticket {
            cx.hear(ticket);
        }
        let why = if up { DROPPED } else { UNREACHED };
        match (page, ticket) {
            (Some(_), Some(ticket)) => self.ask_more(ticket),
            (Some(_), None) => self.changes_unanswered(app, why),
            (None, ticket) => {
                self.ask_changes(ticket);
                if ticket.is_none() {
                    self.changes_unanswered(app, why);
                }
            }
        }
    }

    fn read_answered(
        &mut self,
        app: &App,
        ticket: Ticket,
        said: Result<&PullRequestDetail, &str>,
        cx: &mut dyn Context,
    ) {
        if self.answered(app, ticket, said) {
            self.read_changes(app, None, cx);
        }
    }

    fn changes_read(
        &mut self,
        app: &App,
        ticket: Ticket,
        said: Result<(&Diff, Option<u32>), &str>,
        cx: &mut dyn Context,
    ) {
        if self.changes_answered(app, ticket, said) {
            self.read_more(app, cx);
        }
    }

    fn held(&self, model: &Model) -> Held {
        let thread = model.thread_shown();
        let readings = thread.as_ref().map(|thread| Readings::of(thread, self.state.id())).unwrap_or_default();
        Held { thread: model.shown(), readings, watch: self.watch(model) }
    }

    /// Whether the thread's agent watches it, where the thread can watch it or does.
    fn watch(&self, model: &Model) -> Option<bool> {
        let thread = model.thread(model.shown()?)?;
        shared::watch(&thread, self.state.id())
    }

    fn act(&mut self, app: &App, act: PullRequestAct, cx: &mut dyn Context) {
        let model = cx.model();
        let Some(thread) = model.shown() else { return };
        let up = model.up(thread.machine);
        let at = self.state.id().at(thread);
        let ticket = up.then(|| cx.daemons().act_on_pull_request(at, act.clone()).ok()).flatten();
        if let Some(ticket) = ticket {
            cx.hear(ticket);
        }
        self.acting(app, ticket, act);
        if ticket.is_none() {
            self.refocus(app, &cx.model());
        }
    }

    /// Among the panes, it reads again after the act; kept closed, it does once it opens.
    fn acted_heard(
        &mut self,
        app: &App,
        ticket: Ticket,
        said: Result<&PullRequestActOutcome, &str>,
        cx: &mut dyn Context,
    ) {
        if self.acted(app, ticket, said) && self.among {
            self.read_again(app, cx);
            self.refocus(app, &cx.model());
        }
    }

    /// The link dropped before the daemon answered. The pull request as last read stays, and is read again once the
    /// link is back.
    fn dropped(&mut self, app: &App, ticket: Ticket, cx: &mut dyn Context) {
        let changes = [self.changes_asked, self.more_asked];
        if self.acting.take_if(|acting| *acting == ticket).is_some() {
            self.state.act_unanswered(DROPPED, &|text| one_line(app, text));
            self.refocus(app, &cx.model());
        } else if changes.contains(&Some(ticket)) {
            self.changes_unanswered(app, DROPPED);
        }
    }

    /// A box whose post failed takes the keyboard back, where its pane has the keys.
    fn refocus(&self, app: &App, model: &Model) {
        if model.has_keys() {
            PullRequestPane::focus(self, app);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::*;
    use lithium_protocol::request;
    use lithium_protocol::{
        Change, ClientMessage, Contents, DaemonLine, Diff, DiffPage, Discussion, Failure, FileDiff, LinkSource,
        MergeMethod, PullRequestAccess, PullRequestAct, PullRequestDetail, PullRequestLink, PullRequestSnapshot,
        PullRequestState, Remark, RequestId, Since, Thread, ThreadEvent,
    };
    use opentui::testing::TestApp;

    fn detail(updated: u64) -> PullRequestDetail {
        PullRequestDetail {
            url: "https://github.com/someone/project/pull/7".to_owned(),
            title: "Run the checks".to_owned(),
            state: PullRequestState::Open,
            is_draft: false,
            author: None,
            head_branch: "checks".to_owned(),
            base_branch: "main".to_owned(),
            head: Some("abcdef1234567890".to_owned()),
            merge_methods: vec![MergeMethod::Merge, MergeMethod::Squash],
            access: PullRequestAccess { writes: true, updates: true, authored: false },
            updated: Some(updated),
            changed_files: 1,
            additions: 1,
            deletions: 0,
            labels: Vec::new(),
            body: String::new(),
            checks: Vec::new(),
            reviewers: Vec::new(),
            discussions: Vec::new(),
            discussions_cut: false,
        }
    }

    fn changed(path: &str) -> Diff {
        let hunks = Contents::Hunks("@@ -0,0 +1 @@\n+one\n".to_owned());
        let file = FileDiff { path: path.to_owned(), from: None, change: Change::Added, lines: None, contents: hunks };
        Diff { since: Since::PullRequest, files: vec![file], cut: Vec::new() }
    }

    fn changes(request: RequestId, path: &str) -> DaemonLine {
        lithium_testing::reply(request, Ok(DiffPage { diff: changed(path), more: None }))
    }

    fn asked(changes: bool) -> Vec<RequestId> {
        let asked = requests().into_iter().filter_map(|(request, message)| match message {
            ClientMessage::PullRequest(request::PullRequest { .. }) if !changes => Some(request),
            ClientMessage::PullRequestDiff(request::PullRequestDiff { .. }) if changes => Some(request),
            _ => None,
        });
        asked.collect()
    }

    fn read(request: RequestId, pull_request: PullRequestDetail) -> DaemonLine {
        lithium_testing::reply(request, Ok(pull_request))
    }

    fn linked() -> Thread {
        let mut thread = earlier();
        thread.pull_requests = vec![PullRequestLink {
            host: "github.com".to_owned(),
            repository: "someone/project".to_owned(),
            number: 7,
            url: "https://github.com/someone/project/pull/7".to_owned(),
            source: LinkSource::Agent,
            snapshot: None,
            watch: None,
            linked: None,
        }];
        thread
    }

    #[test]
    fn its_changes_are_read_again_once_it_is_seen_to_have_changed_and_an_older_read_never_shows() {
        let (app, _) = showing(COVERED, 24, linked());
        let give = |line: DaemonLine| {
            app.proxy().send(line).unwrap();
            settled(&app)
        };
        let read = |updated: u64| {
            let request = *asked(false).last().expect("the pull request was asked for");
            give(read(request, detail(updated)))
        };
        let synced = |title: &str| {
            let snapshot = PullRequestSnapshot {
                state: PullRequestState::Open,
                title: title.to_owned(),
                head_branch: "checks".to_owned(),
                base_branch: "main".to_owned(),
                is_draft: false,
                lines: None,
                ended: None,
            };
            let (host, repository) = ("github.com".to_owned(), "someone/project".to_owned());
            give(said_of_thread(event(ThreadEvent::PullRequestSynced { host, repository, number: 7, snapshot })))
        };
        crate::testing::shortcut(&app, "g p");
        read(1000);
        app.press("c");
        settled(&app);
        let first = asked(true)[0];
        give(changes(first, "before.rs"));
        synced("Renamed");
        let unchanged = read(1000);
        synced("Renamed again");
        read(2000);
        let late = give(changes(first, "late.rs"));
        let second = *asked(true).last().unwrap();
        let after = give(changes(second, "after.rs"));

        assert!(unchanged.contains("before.rs"), "{unchanged}");
        assert_eq!(asked(true).len(), 2);
        assert!(!late.contains("late.rs"), "{late}");
        assert!(after.contains("after.rs"), "{after}");
    }

    #[test]
    fn files_that_come_a_page_at_a_time_are_read_on_once_the_last_one_read_is_chosen() {
        let app = opened(detail(1000));
        app.press("c");
        settled(&app);
        let pages = || {
            let pages = requests().into_iter().filter_map(|(request, message)| match message {
                ClientMessage::PullRequestDiff(request::PullRequestDiff { page, .. }) => Some((request, page)),
                _ => None,
            });
            pages.collect::<Vec<_>>()
        };
        let give = |request: RequestId, path: &str, more: Option<u32>| {
            let diff = changed(path);
            app.proxy().send(lithium_testing::reply(request, Ok(DiffPage { diff, more }))).unwrap();
            settled(&app)
        };
        let (first, _) = pages()[0];
        give(first, "first.rs", Some(2));
        let &(second, page) = pages().last().unwrap();
        let both = give(second, "second.rs", None);

        assert_eq!(page, Some(2));
        assert!(both.contains("first.rs") && both.contains("second.rs"), "{both}");
        assert_eq!(pages().len(), 2);
    }

    fn opened(read: PullRequestDetail) -> TestApp {
        // Wide enough that the pane is beside the page, as it is in use.
        let (app, _) = showing(170, 30, linked());
        crate::testing::shortcut(&app, "g p");
        let request = *asked(false).last().expect("the pull request was asked for");
        app.proxy().send(self::read(request, read)).unwrap();
        settled(&app);
        app
    }

    #[test]
    fn comparison_images_are_read_at_the_revisions_the_reviewer_was_shown() {
        let mut pull = detail(1000);
        pull.head_branch = "feat/checks".to_owned();
        pull.body = "| Before | After |\n| --- | --- |\n\
            | ![](https://github.com/someone/project/blob/1234567/ui.png?raw=true) \
            | ![](https://github.com/someone/project/blob/feat/checks/ui.png) |"
            .to_owned();
        let id = super::PullRequestId::named("github.com", "someone/project", 7);
        let mut state = super::PullRequestState::new(id);
        state.answered(Ok(&pull), &str::to_owned);
        let revisions: Vec<_> = state
            .prose
            .images
            .iter()
            .filter_map(|(source, _)| match source {
                lithium_client::pictures::Source::GitHub(lithium_protocol::GitHubImage::File {
                    revision,
                    path,
                    ..
                }) if path == "ui.png" => Some(revision.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(revisions, ["1234567", "abcdef1234567890"]);
    }

    fn act() -> (RequestId, PullRequestAct) {
        let mut acts = requests().into_iter().filter_map(|(request, message)| match message {
            ClientMessage::PullRequestAct(request::PullRequestAct { act, .. }) => Some((request, act)),
            _ => None,
        });
        acts.next_back().expect("an act was sent")
    }

    #[test]
    fn a_merge_is_by_the_way_marked_and_pinned_to_the_head_that_was_read() {
        let app = opened(detail(1000));
        app.press("m");
        app.press("down");
        let snapshot = PullRequestSnapshot {
            state: PullRequestState::Open,
            title: "Run every check".to_owned(),
            head_branch: "checks".to_owned(),
            base_branch: "main".to_owned(),
            is_draft: false,
            lines: None,
            ended: None,
        };
        let (host, repository) = ("github.com".to_owned(), "someone/project".to_owned());
        app.proxy().send(event(ThreadEvent::PullRequestSynced { host, repository, number: 7, snapshot })).unwrap();
        settled(&app);
        let request = *asked(false).last().unwrap();
        let mut moved = detail(2000);
        moved.title = "Run every check again".to_owned();
        moved.head = Some("0123456789abcdef".to_owned());
        app.proxy().send(read(request, moved)).unwrap();
        let reread = settled(&app);
        app.press("enter");
        app.press("right");
        app.press("enter");
        settled(&app);

        let (_, merge) = act();
        let head = "abcdef1234567890".to_owned();
        assert!(reread.contains("Run every check again"), "{reread}");
        assert_eq!(merge, PullRequestAct::Merge { method: MergeMethod::Squash, head });
    }

    #[test]
    fn a_reply_that_is_not_posted_keeps_what_was_written_through_its_pane_closing() {
        let mut read = detail(1000);
        let remark =
            Remark { author: Some("reviewer".to_owned()), bot: false, body: "Why?".to_owned(), at: None, review: None };
        let discussion = Discussion {
            id: Some("RT_1".to_owned()),
            path: Some("src/main.rs".to_owned()),
            line: Some(12),
            finished: false,
            remarks: vec![remark],
            more: false,
        };
        read.discussions = vec![discussion];
        let app = opened(read.clone());
        app.press("tab");
        app.press("enter");
        app.type_text("Because it cannot fail");
        app.press("enter");
        settled(&app);
        let (request, reply) = act();
        let reason = "HTTP 403".to_owned();
        app.proxy().send(lithium_testing::reply::<()>(request, Err(Failure::failed(reason)))).unwrap();
        crate::testing::shortcut(&app, "g p");
        crate::testing::shortcut(&app, "g p");
        let again = *asked(false).last().unwrap();
        app.proxy().send(self::read(again, read)).unwrap();
        let frame = settled(&app);

        let body = "Because it cannot fail".to_owned();
        assert_eq!(reply, PullRequestAct::Reply { discussion: "RT_1".to_owned(), body });
        assert!(frame.contains("Because it cannot fail"), "{frame}");
    }

    #[test]
    fn tab_in_a_box_being_written_in_leaves_its_words_there() {
        let app = opened(detail(1000));
        app.press("enter");
        app.type_text("All");
        app.press("tab");
        app.type_text(" of");
        app.press("shift+tab");
        app.type_text(" it");
        app.press("enter");
        settled(&app);

        assert_eq!(act().1, PullRequestAct::Comment { body: "All of it".to_owned() });
    }
}
