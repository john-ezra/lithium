//! The details of the thread on the page, in a column on its right, as T3 Code's thread details card sits beside its
//! chat: its title, what a message sent now would run on, how full its context window is, the user's usage limits, its
//! pull requests, its agents, and the commands its agent left running, a blank row between them, and none of them drawn that has nothing to say. On the page
//! of a thread yet to start, the limits are those of each of the user's accounts on the page's machine, as T3 Code's
//! usage page shows every provider's, so that they can be read before any thread runs.
//!
//! The column only shows, and takes no key. It says what the session row says, in the session row's words, so where
//! it says all of that, the page leaves the row out; and where it has too few rows for all of that, it leaves all of
//! it to the row, so that nothing is said twice. What a message runs on it says in the words of the message box,
//! which says it too.

use crate::agents::{self, Agent, Lineage};
use crate::fit::{columns, cut_end, one_line, wrapped_within};
use crate::frame::Room;
use crate::limits::{self, Fill, Gauge, Gauged, NOT_YET_KNOWN};
use crate::list::{Stands, standing_word};
use lithium_protocol::{Account, BackgroundCommand, Context, Limits, Thread, ThreadState};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;

/// What the column has to say.
pub struct Said<'a> {
    /// The thread on the page, if it is one its daemon has, and not one yet to start.
    pub thread: Option<&'a Thread>,
    /// The model, with its options, and the mode that a message sent now would run on, each as the message box says
    /// it, if the page says either.
    pub runs_on: Option<(String, String)>,
    /// The thread's agents, as the agents' view lists them.
    pub agents: Lineage,
    /// The user's accounts on the page's machine, whose limits show where the page has no thread.
    pub accounts: &'a [Account],
    /// The time, in seconds since the Unix epoch.
    pub now: u64,
}

pub struct Details {
    pub view: View,
    text: Text,
    /// Where it draws.
    room: Room,
}

/// The columns on each side of what the column says, as opencode's side panel has them.
const MARGIN: u16 = 2;

/// What names a thread yet to start.
const NEW: &str = "New thread";

/// The most rows a title takes, and the model with its options.
const TITLE_ROWS: usize = 2;
const MODEL_ROWS: usize = 2;

/// The most pull requests that show before the rest are counted. T3 Code's card shows one and opens the rest by a
/// button, which the column has no key for.
const PULL_REQUESTS_MOST: usize = 3;

/// The most commands that show before the rest are counted.
const COMMANDS_MOST: usize = 4;

/// The columns of an agent's mark, and the gap after it.
const MARK_COLUMNS: usize = 2;

/// A row of the column.
type Line = Vec<Span<'static>>;

/// A part of the column: a heading, and what shows under it.
struct Section {
    /// The rows that show whole, or not at all.
    head: Vec<Line>,
    /// A list's entries, each in its rows, after the head: as many show as fit, at most `most`, and a last row counts
    /// the rest, `indent` columns in.
    entries: Vec<Vec<Line>>,
    most: usize,
    indent: usize,
    /// The rows that show whole after the list, or not at all.
    tail: Vec<Line>,
    /// Whether the session row says it too.
    in_session: bool,
}

impl Details {
    pub fn new(app: &App, room: &Room) -> Self {
        let text = Text::new(app, "").wrap(WrapMode::None);
        let view = View::new(app).shrink(0.0).padding_x(MARGIN).padding_y(1);
        let view = view.overflow(Overflow::Hidden).child(&text).visible(false);
        Self { view, text, room: room.clone() }
    }

    /// Says `said` in the room it has, and says whether what the session row would say is in it. The sections keep
    /// their order, and where the rows run out the last give way: a list shows the entries that fit and counts the
    /// rest, and a section with no room for its head, or for one entry under it, is not drawn, nor any after it.
    /// Where that would leave out any of what the session row says, all of that is left to the row.
    pub fn draw(&self, app: &App, said: &Said) -> bool {
        let theme = app.theme();
        self.view.bg(theme.surface);
        self.text.fg(theme.foreground);
        let (width, height) = self.room.size();
        let pen = Pen { app, theme: &theme, inside: usize::from(width.saturating_sub(2 * MARGIN)) };
        let rows = usize::from(height.saturating_sub(2));
        let mut sections = pen.sections(said);
        let (mut lines, drawn) = pen.fitted(&sections, rows);
        let in_session = sections[drawn..].iter().all(|section| !section.in_session);
        if !in_session {
            sections.retain(|section| !section.in_session);
            lines = pen.fitted(&sections, rows).0;
        }
        let parted: Span<'static> = "\n".into();
        self.text.set_text(lines.join(&parted));
        in_session
    }
}

impl Section {
    /// A section that shows whole, or not at all.
    fn whole(head: Vec<Line>, in_session: bool) -> Self {
        Self { head, entries: Vec::new(), most: 0, indent: 0, tail: Vec::new(), in_session }
    }

    /// The rows it shows in `room` rows, if it shows in so few.
    fn within(&self, pen: &Pen, room: usize) -> Option<Vec<Line>> {
        let room = room.checked_sub(self.head.len() + self.tail.len())?;
        let mut lines = self.head.clone();
        if self.entries.is_empty() {
            lines.extend(self.tail.iter().cloned());
            return Some(lines);
        }
        let fits = |shown: &usize| {
            let rows: usize = self.entries[..*shown].iter().map(Vec::len).sum();
            rows + usize::from(*shown < self.entries.len()) <= room
        };
        let shown = (1..=self.entries.len().min(self.most)).rev().find(fits)?;
        lines.extend(self.entries[..shown].iter().flatten().cloned());
        let rest = self.entries.len() - shown;
        if rest > 0 {
            lines.push(pen.muted(&format!("{:indent$}{rest} more", "", indent = self.indent)));
        }
        lines.extend(self.tail.iter().cloned());
        Some(lines)
    }
}

/// What the column's rows are written with.
struct Pen<'a> {
    app: &'a App,
    theme: &'a Theme,
    /// The columns of a row.
    inside: usize,
}

impl Pen<'_> {
    /// The rows of as many of `sections` as show in `rows` rows, from the first, a blank row between two, and how many
    /// of them that is.
    fn fitted(&self, sections: &[Section], rows: usize) -> (Vec<Line>, usize) {
        let (mut lines, mut drawn): (Vec<Line>, usize) = (Vec::new(), 0);
        for section in sections {
            let gap = usize::from(!lines.is_empty());
            let room = rows.checked_sub(lines.len() + gap);
            let Some(shown) = room.and_then(|room| section.within(self, room)) else { break };
            lines.extend(std::iter::repeat_n(Line::new(), gap));
            lines.extend(shown);
            drawn += 1;
        }
        (lines, drawn)
    }

    /// The sections that have something to say of `said`, in the order they show.
    fn sections(&self, said: &Said) -> Vec<Section> {
        let thread = said.thread;
        let sections = [
            Some(self.title(thread)),
            said.runs_on.as_ref().and_then(|(model, mode)| self.runs_on(model, mode)),
            thread.map(|thread| self.context(thread.context)),
            match thread {
                Some(thread) => self.limits(&thread.limits, said.now),
                None => self.accounts_limits(said.accounts, said.now),
            },
            thread.and_then(|thread| self.pull_requests(thread)),
            self.agents(&said.agents),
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

    /// The limits of each of `accounts` that has any to say, each under its name: those heard, and that they are not
    /// yet known while its provider has yet to say. An account whose provider has no way to say them, or said none,
    /// as one not signed in does, is left out, as T3 Code's usage page leaves out a provider it cannot read.
    fn accounts_limits(&self, accounts: &[Account], now: u64) -> Option<Section> {
        let theme = self.theme;
        let entry = |account: &Account| {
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
        let listed = Section { head, entries, most: usize::MAX, indent: 0, tail: Vec::new(), in_session: false };
        (!listed.entries.is_empty()).then_some(listed)
    }

    /// The rows of each of `windows`: its name, how much of it is used and a meter of that, and when it resets.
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
        let entries: Vec<Vec<Line>> = thread.shown_pull_requests().iter().map(entry).collect();
        let head = vec![self.heading("Pull requests", None)];
        let listed =
            Section { head, entries, most: PULL_REQUESTS_MOST, indent: 0, tail: Vec::new(), in_session: false };
        (!listed.entries.is_empty()).then_some(listed)
    }

    /// The thread's agents, as T3 Code's lineage lists them: its heading, saying how many run, the thread it was
    /// delegated from and its children that have yet to end, six at most, and then a line for those that ended, which
    /// the column only counts, since it takes no key to open them. Where there is nothing but that line, it names
    /// itself, with no heading, as T3 Code's does.
    fn agents(&self, lineage: &Lineage) -> Option<Section> {
        if lineage.is_empty() {
            return None;
        }
        let theme = self.theme;
        let room = self.inside.saturating_sub(MARK_COLUMNS);
        let entry = |agent: &Agent| {
            let stands = match agent.state {
                "asking" => Stands::In(ThreadState::Asking),
                "running" | "starting" => Stands::In(ThreadState::Working),
                "failed" => Stands::In(ThreadState::Failed),
                "finished" => Stands::Done,
                _ => Stands::In(ThreadState::Idle),
            };
            let mark = format!("{:MARK_COLUMNS$}", stands.mark()).fg(stands.word(theme).1);
            // As T3 Code's row ends: how long it ran, or where it failed, that it did.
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
        Some(Section { head, entries, most, indent: MARK_COLUMNS, tail, in_session: false })
    }

    /// The commands the thread's agent left running in the background, each in its provider's words, as T3 Code's
    /// thread names each that runs, under a heading that counts them.
    fn commands(&self, thread: &Thread) -> Option<Section> {
        let theme = self.theme;
        let entry = |command: &BackgroundCommand| {
            vec![vec![cut_end(self.app, &one_line(self.app, &command.text), self.inside).fg(theme.foreground)]]
        };
        let entries: Vec<Vec<Line>> = thread.commands.iter().map(entry).collect();
        let running = format!("{} running", entries.len()).fg(theme.muted);
        let head = vec![self.heading("Commands", Some(running))];
        let listed = Section { head, entries, most: COMMANDS_MOST, indent: 0, tail: Vec::new(), in_session: false };
        (!listed.entries.is_empty()).then_some(listed)
    }

    /// A section's heading, `name`, with `right` at the row's end.
    fn heading(&self, name: &'static str, right: Option<Span<'static>>) -> Line {
        self.spread(name.fg(self.theme.foreground).bold(), right)
    }

    /// `text` in the muted colour, cut to a row.
    fn muted(&self, text: &str) -> Line {
        vec![cut_end(self.app, text, self.inside).fg(self.theme.muted)]
    }

    /// `left` at the row's start, cut where it would run into `right`, and `right` at the row's end.
    fn spread(&self, left: Span<'static>, right: Option<Span<'static>>) -> Line {
        let beside = right.as_ref().map_or(0, |right| columns(self.app, &right.content) + 1);
        let cut = cut_end(self.app, &left.content, self.inside.saturating_sub(beside));
        let gap = self.inside.saturating_sub(columns(self.app, &cut) + beside.saturating_sub(1));
        let left = Span { content: cut.into(), ..left };
        let right = right.map(|right| [" ".repeat(gap).into(), right]);
        [left].into_iter().chain(right.into_iter().flatten()).collect()
    }

    /// A meter the row's width, `percent` of it in `color` and the rest in the theme's track: where anything is used,
    /// at least a column, as T3 Code's bar keeps a sliver.
    fn meter(&self, percent: u8, color: Color) -> Line {
        let used = (self.inside * usize::from(percent.min(100)) + 50) / 100;
        let used = used.max(usize::from(percent > 0)).min(self.inside);
        vec!["━".repeat(used).fg(color), "━".repeat(self.inside - used).fg(self.theme.track)]
    }
}
