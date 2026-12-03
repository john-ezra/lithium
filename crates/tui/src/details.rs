//! The column takes no key. It says what the session row says, in the row's words: where it says all of that, the page
//! leaves the row out, and where it has too few rows for all of it, it leaves all of it to the row, so that nothing is
//! said twice. A click on a pull request opens it beside the thread, as the "New pane" chooser does by key.

use crate::agents::{self, Agent, Lineage};
use crate::click::{Click, Clicked, Clicks};
use crate::fit::{columns, cut_end, one_line, wrapped_within};
use crate::frame::Room;
use crate::limits::{self, Fill, Gauge, Gauged, NOT_YET_KNOWN};
use crate::list::{Stands, standing_word};
use crate::pull_request::PullRequestId;
use lithium_protocol::{Account, BackgroundCommand, Context, Limits, Thread, ThreadState};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub struct Said<'a> {
    /// None for a thread yet to start.
    pub thread: Option<&'a Thread>,
    /// Each in the message box's words.
    pub runs_on: Option<(String, String)>,
    pub agents: Lineage,
    /// The accounts of the provider the new thread would start on. Their limits show only where the page has no thread.
    pub accounts: Vec<&'a Account>,
    /// Seconds since the Unix epoch.
    pub now: u64,
    /// As [`Stands::mark`] takes it.
    pub turn: usize,
}

pub struct Details {
    pub view: View,
    text: Text,
    room: Room,
    among: u64,
    /// The pull request each row drawn opens.
    opens: Rc<RefCell<Vec<Option<PullRequestId>>>>,
    spins: Cell<bool>,
}

/// As opencode's side panel has them.
const MARGIN: u16 = 2;

const NEW: &str = "New thread";

const TITLE_ROWS: usize = 2;
const MODEL_ROWS: usize = 2;

/// More than T3 Code's one, since T3 Code opens the rest by a button, which the column has no key for.
const PULL_REQUESTS_MOST: usize = 3;

const COMMANDS_MOST: usize = 4;

/// The mark and the gap after it.
const MARK_COLUMNS: usize = 2;

type Line = Vec<Span<'static>>;

struct Section {
    /// Shown whole, or not at all.
    head: Vec<Line>,
    /// As many show as fit, at most `most`, and a last row `indent` columns in counts the rest.
    entries: Vec<Vec<Line>>,
    most: usize,
    indent: usize,
    /// Shown whole after the list, or not at all.
    tail: Vec<Line>,
    /// The pull request each entry opens; empty where the entries open nothing.
    opens: Vec<PullRequestId>,
    /// Whether the session row says it too.
    in_session: bool,
}

impl Details {
    pub fn new(app: &App, room: &Room, clicks: &Clicks) -> Self {
        let text = Text::new(app, "").wrap(WrapMode::None);
        let view = View::new(app).shrink(0.0).padding_x(MARGIN).padding_y(1);
        let view = view.overflow(Overflow::Hidden).child(&text).visible(false);
        let (among, opens) = (clicks.rows(), Rc::new(RefCell::new(Vec::new())));
        let drawn = opens.clone();
        clicks.within(&text, move |rect, _, y| {
            let at = usize::try_from(i64::from(y) - rect.screen_y as i64).ok()?;
            drawn.borrow().get(at).copied().flatten().map(|_| Click::Row(Clicked { among, at }))
        });
        Self { view, text, room: room.clone(), among, opens, spins: Cell::new(false) }
    }

    /// The pull request a click on the row opens.
    pub fn pointed(&self, row: Clicked) -> Option<PullRequestId> {
        (row.among == self.among).then(|| self.opens.borrow().get(row.at).copied().flatten()).flatten()
    }

    /// Whether what was drawn lists an agent at work, whose mark turns.
    pub fn spins(&self) -> bool {
        self.spins.get()
    }

    /// Returns whether what the session row would say is in it. Where the rows run out the last sections give way, and
    /// where that would leave out any of what the session row says, all of that is left to the row.
    pub fn draw(&self, app: &App, said: &Said) -> bool {
        let theme = app.theme();
        self.view.bg(theme.surface);
        self.text.fg(theme.foreground);
        let (width, height) = self.room.size();
        let pen = Pen { app, theme: &theme, inside: usize::from(width.saturating_sub(2 * MARGIN)) };
        let rows = usize::from(height.saturating_sub(2));
        let agents = said.agents.related.iter().chain(&said.agents.active);
        self.spins.set(agents.map(stands).any(|stands| matches!(stands, Stands::In(ThreadState::Working))));
        let mut sections = pen.sections(said);
        let (mut lines, drawn) = pen.fitted(&sections, rows);
        let in_session = sections[drawn..].iter().all(|section| !section.in_session);
        if !in_session {
            sections.retain(|section| !section.in_session);
            lines = pen.fitted(&sections, rows).0;
        }
        let (lines, opens): (Vec<Line>, Vec<Option<PullRequestId>>) = lines.into_iter().unzip();
        *self.opens.borrow_mut() = opens;
        let parted: Span<'static> = "\n".into();
        self.text.set_text(lines.join(&parted));
        in_session
    }
}

fn stands(agent: &Agent) -> Stands {
    match agent.state {
        "asking" => Stands::In(ThreadState::Asking),
        "running" | "starting" => Stands::In(ThreadState::Working),
        "failed" => Stands::In(ThreadState::Failed),
        "finished" => Stands::Done,
        _ => Stands::In(ThreadState::Idle),
    }
}

impl Section {
    fn whole(head: Vec<Line>, in_session: bool) -> Self {
        Self { head, entries: Vec::new(), most: 0, indent: 0, tail: Vec::new(), opens: Vec::new(), in_session }
    }

    /// None if it cannot show in `room` rows. Each row comes with the pull request it opens.
    fn within(&self, pen: &Pen, room: usize) -> Option<Vec<(Line, Option<PullRequestId>)>> {
        let room = room.checked_sub(self.head.len() + self.tail.len())?;
        let plain = |lines: &[Line]| lines.iter().cloned().map(|line| (line, None)).collect::<Vec<_>>();
        let mut lines = plain(&self.head);
        if self.entries.is_empty() {
            lines.extend(plain(&self.tail));
            return Some(lines);
        }
        let fits = |shown: &usize| {
            let rows: usize = self.entries[..*shown].iter().map(Vec::len).sum();
            rows + usize::from(*shown < self.entries.len()) <= room
        };
        let shown = (1..=self.entries.len().min(self.most)).rev().find(fits)?;
        for (at, entry) in self.entries[..shown].iter().enumerate() {
            lines.extend(entry.iter().cloned().map(|line| (line, self.opens.get(at).copied())));
        }
        let rest = self.entries.len() - shown;
        if rest > 0 {
            lines.push((pen.muted(&format!("{:indent$}{rest} more", "", indent = self.indent)), None));
        }
        lines.extend(plain(&self.tail));
        Some(lines)
    }
}

struct Pen<'a> {
    app: &'a App,
    theme: &'a Theme,
    inside: usize,
}

impl Pen<'_> {
    /// Returns the rows, and how many sections they hold.
    fn fitted(&self, sections: &[Section], rows: usize) -> (Vec<(Line, Option<PullRequestId>)>, usize) {
        let (mut lines, mut drawn): (Vec<(Line, Option<PullRequestId>)>, usize) = (Vec::new(), 0);
        for section in sections {
            let gap = usize::from(!lines.is_empty());
            let room = rows.checked_sub(lines.len() + gap);
            let Some(shown) = room.and_then(|room| section.within(self, room)) else { break };
            lines.extend(std::iter::repeat_n((Line::new(), None), gap));
            lines.extend(shown);
            drawn += 1;
        }
        (lines, drawn)
    }

    fn sections(&self, said: &Said) -> Vec<Section> {
        let thread = said.thread;
        let sections = [
            Some(self.title(thread)),
            said.runs_on.as_ref().and_then(|(model, mode)| self.runs_on(model, mode)),
            thread.map(|thread| self.context(thread.context)),
            match thread {
                Some(thread) => self.limits(&thread.limits, said.now),
                None => self.accounts_limits(&said.accounts, said.now),
            },
            thread.and_then(|thread| self.pull_requests(thread)),
            self.agents(&said.agents, said.turn),
            thread.and_then(|thread| self.commands(thread)),
        ];
        sections.into_iter().flatten().collect()
    }

    fn title(&self, thread: Option<&Thread>) -> Section {
        let title = thread.map(|thread| one_line(self.app, &thread.title())).filter(|title| !title.is_empty());
        let rows = wrapped_within(self.app, title.as_deref().unwrap_or(NEW), self.inside, TITLE_ROWS);
        Section::whole(rows.into_iter().map(|row| vec![row.fg(self.theme.foreground).bold()]).collect(), false)
    }

    fn runs_on(&self, model: &str, mode: &str) -> Option<Section> {
        let mut rows = wrapped_within(self.app, model, self.inside, MODEL_ROWS);
        rows.push(mode.to_owned());
        rows.retain(|row| !row.is_empty());
        let rows = rows.iter().map(|row| self.muted(row));
        (rows.len() > 0).then(|| Section::whole([self.heading("Model", None)].into_iter().chain(rows).collect(), false))
    }

    fn context(&self, context: Option<Context>) -> Section {
        let head = match context.map(|context| limits::fill(context, self.theme)) {
            Some(Fill { used, of: Some((size, full, color)) }) => vec![
                self.heading("Context", Some(format!("{full}%").fg(color))),
                self.meter(full, color),
                self.muted(&format!("{used} of {size} tokens")),
            ],
            Some(Fill { used, of: None }) => {
                vec![self.heading("Context", None), self.muted(&format!("{used} tokens"))]
            }
            None => vec![self.heading("Context", None), self.muted(NOT_YET_KNOWN)],
        };
        Section::whole(head, true)
    }

    fn limits(&self, limits: &Limits, now: u64) -> Option<Section> {
        let muted = self.theme.muted;
        let head = match limits::gauged(limits, now, self.theme) {
            Gauged::Unknown(why) => vec![self.heading("Limits", None), self.muted(why)],
            Gauged::Heard { windows, .. } if windows.is_empty() => return None,
            Gauged::Heard { windows, age } => {
                let mut head = vec![self.heading("Limits", age.map(|age| age.fg(muted)))];
                head.extend(self.gauges(windows));
                head
            }
        };
        Some(Section::whole(head, true))
    }

    fn accounts_limits(&self, accounts: &[&Account], now: u64) -> Option<Section> {
        let theme = self.theme;
        let entry = |account: &&Account| {
            let name = one_line(self.app, &account.name).fg(theme.foreground);
            match (&account.limits, limits::gauged(&account.limits, now, theme)) {
                (Limits::NotYetKnown, Gauged::Unknown(why)) => Some(vec![self.spread(name, Some(why.fg(theme.muted)))]),
                (_, Gauged::Heard { windows, age }) if !windows.is_empty() => {
                    let mut rows = vec![self.spread(name, age.map(|age| age.fg(theme.muted)))];
                    rows.extend(self.gauges(windows));
                    Some(rows)
                }
                _ => None,
            }
        };
        let entries: Vec<Vec<Line>> = accounts.iter().filter_map(entry).collect();
        let head = vec![self.heading("Limits", None)];
        let (most, tail, opens) = (usize::MAX, Vec::new(), Vec::new());
        let listed = Section { head, entries, most, indent: 0, tail, opens, in_session: false };
        (!listed.entries.is_empty()).then_some(listed)
    }

    fn gauges(&self, windows: Vec<Gauge>) -> Vec<Line> {
        let muted = self.theme.muted;
        let mut rows = Vec::new();
        for Gauge { name, used, reset } in windows {
            rows.push(self.spread(name.fg(muted), used.map(|(used, color)| format!("{used}%").fg(color))));
            rows.extend(used.map(|(used, color)| self.meter(used, color)));
            rows.extend(reset.map(|reset| self.muted(&reset)));
        }
        rows
    }

    fn pull_requests(&self, thread: &Thread) -> Option<Section> {
        let theme = self.theme;
        let entry = |link: &lithium_protocol::PullRequestLink| {
            let stands = link.standing().map(|standing| standing_word(standing, theme));
            let stands = stands.map(|(word, color)| format!(" {word}").fg(color));
            let watched = link.watching().map(|_| " · watched".fg(theme.muted));
            let named = [Some(format!("#{}", link.number).fg(theme.foreground)), stands, watched];
            let title = link.snapshot.as_ref().map(|snapshot| one_line(self.app, &snapshot.title));
            let title = title.filter(|title| !title.is_empty()).map(|title| self.muted(&title));
            [named.into_iter().flatten().collect()].into_iter().chain(title).collect()
        };
        let shown = thread.shown_pull_requests();
        let entries: Vec<Vec<Line>> = shown.iter().map(entry).collect();
        let opens = shown.iter().map(PullRequestId::of).collect();
        let head = vec![self.heading("Pull requests", None)];
        let (most, tail) = (PULL_REQUESTS_MOST, Vec::new());
        let listed = Section { head, entries, most, indent: 0, tail, opens, in_session: false };
        (!listed.entries.is_empty()).then_some(listed)
    }

    /// Ended children are only counted, since the column takes no key to open them.
    fn agents(&self, lineage: &Lineage, turn: usize) -> Option<Section> {
        if lineage.is_empty() {
            return None;
        }
        let theme = self.theme;
        let room = self.inside.saturating_sub(MARK_COLUMNS);
        let entry = |agent: &Agent| {
            let stands = stands(agent);
            let mark = format!("{:MARK_COLUMNS$}", stands.mark(turn)).fg(stands.word(theme).1);
            let end = match agent.ran_for() {
                Some(ran) => ran.fg(theme.muted),
                None if agent.state == "failed" => agent.state.fg(theme.error),
                None => "".into(),
            };
            let beside = columns(self.app, &end.content);
            let title = cut_end(self.app, &one_line(self.app, &agent.title), room.saturating_sub(beside + 1));
            let gap = room.saturating_sub(columns(self.app, &title) + beside);
            let first = vec![mark, title.fg(theme.foreground), " ".repeat(gap).into(), end];
            // The thread delegated from is told from the tasks by the word the agents' view gives it.
            let parent = (agent.state == "parent").then_some(agent.state);
            let runs_on = one_line(self.app, &agent.runs_on);
            let under = parent.into_iter().chain([runs_on.as_str()]).filter(|part| !part.is_empty());
            let under = cut_end(self.app, &under.collect::<Vec<_>>().join(" · "), room);
            vec![first, vec![format!("{:MARK_COLUMNS$}{under}", "").fg(theme.muted)]]
        };
        let shown = lineage.related.iter().chain(&lineage.active);
        let entries: Vec<Vec<Line>> = shown.map(entry).collect();
        let lone = entries.is_empty() && lineage.running() == 0;
        let head =
            if lone { Vec::new() } else { vec![self.spread(lineage.heading().fg(theme.foreground).bold(), None)] };
        let tail = match lineage.previous.len() {
            0 => Vec::new(),
            count => {
                let failed = lineage.failed();
                let failed = (failed > 0).then(|| format!("{failed} failed").fg(theme.error));
                let count = format!("{count}").fg(theme.muted);
                let right: Line = failed.into_iter().flat_map(|failed| [failed, " ".into()]).chain([count]).collect();
                let beside: usize = right.iter().map(|span| columns(self.app, &span.content)).sum();
                let name =
                    cut_end(self.app, &format!("▸ {}", agents::PREVIOUS), self.inside.saturating_sub(beside + 1));
                let gap = self.inside.saturating_sub(columns(self.app, &name) + beside);
                vec![[name.fg(theme.muted), " ".repeat(gap).into()].into_iter().chain(right).collect()]
            }
        };
        let most = lineage.related.len() + agents::FIRST_SHOWN;
        Some(Section { head, entries, most, indent: MARK_COLUMNS, tail, opens: Vec::new(), in_session: false })
    }

    fn commands(&self, thread: &Thread) -> Option<Section> {
        let theme = self.theme;
        let entry = |command: &BackgroundCommand| {
            vec![vec![cut_end(self.app, &one_line(self.app, &command.text), self.inside).fg(theme.foreground)]]
        };
        let entries: Vec<Vec<Line>> = thread.commands.iter().map(entry).collect();
        let running = format!("{} running", entries.len()).fg(theme.muted);
        let head = vec![self.heading("Commands", Some(running))];
        let (most, tail, opens) = (COMMANDS_MOST, Vec::new(), Vec::new());
        let listed = Section { head, entries, most, indent: 0, tail, opens, in_session: false };
        (!listed.entries.is_empty()).then_some(listed)
    }

    fn heading(&self, name: &'static str, right: Option<Span<'static>>) -> Line {
        self.spread(name.fg(self.theme.foreground).bold(), right)
    }

    fn muted(&self, text: &str) -> Line {
        vec![cut_end(self.app, text, self.inside).fg(self.theme.muted)]
    }

    fn spread(&self, left: Span<'static>, right: Option<Span<'static>>) -> Line {
        let beside = right.as_ref().map_or(0, |right| columns(self.app, &right.content) + 1);
        let cut = cut_end(self.app, &left.content, self.inside.saturating_sub(beside));
        let gap = self.inside.saturating_sub(columns(self.app, &cut) + beside.saturating_sub(1));
        let left = Span { content: cut.into(), ..left };
        let right = right.map(|right| [" ".repeat(gap).into(), right]);
        [left].into_iter().chain(right.into_iter().flatten()).collect()
    }

    fn meter(&self, percent: u8, color: Color) -> Line {
        let used = (self.inside * usize::from(percent.min(100)) + 50) / 100;
        let used = used.max(usize::from(percent > 0)).min(self.inside);
        vec!["━".repeat(used).fg(color), "━".repeat(self.inside - used).fg(self.theme.track)]
    }
}
