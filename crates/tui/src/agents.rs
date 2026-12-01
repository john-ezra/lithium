//! The agents of a thread, which ctrl+a shows in its page's place: the thread it was delegated from, if it was, and
//! then the tasks it delegated and its agent's subagents, newest first, each with where it stands, what it is, and
//! what it runs on. Enter opens the one chosen, and x stops one that runs, as escape on its own page would, but for a
//! subagent, which its provider runs.

use crate::click::{Clicked, Clicks, Pointed};
use crate::fit::{columns, cut_end, one_line};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::{KeysLine, Shown};
use crate::machine::ThreadAt;
use crate::window::Window;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

/// A row of the view: a thread, and what it says of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    /// The thread, on the machine whose daemon has it; none for one on a machine this interface does not reach.
    pub thread: Option<ThreadAt>,
    /// The task the row is of, by its id, which tells apart two tasks of one child; none for the parent's row.
    pub task: Option<u32>,
    /// Where it stands: "parent" for the thread delegated from, and else how its task stands.
    pub state: &'static str,
    /// Whether x stops it: it runs, and is no subagent, which its provider runs.
    pub stops: bool,
    pub title: String,
    /// Its agent, and what that runs on, as far as it is known.
    pub runs_on: String,
}

/// What the user chose in the view.
#[derive(Debug, PartialEq, Eq)]
pub enum Chosen {
    Open(ThreadAt),
    Stop(ThreadAt),
    Back,
}

pub struct Agents {
    pub view: View,
    title: Text,
    rows: View,
    keys: Text,
    /// What the keys line names, which the keys view lists whole.
    pub named: KeysLine,
    shown: Vec<Agent>,
    /// The row chosen.
    cursor: usize,
    /// Which of the rows show.
    window: Window<usize>,
    theme: Theme,
    /// Where it draws.
    room: Room,
}

/// The columns a row's state takes, its longest word and a gap.
const STATE_COLUMNS: usize = 10;

/// The fewest columns a title is cut to before what its agent runs on gives way to it.
const TITLE_LEAST: usize = 12;

const KEYS: &[Hint] = &[
    Hint::own("enter", "open"),
    Hint::own("esc", "back"),
    Hint::own("x", "stop"),
    Hint::own("↑↓", "choose"),
    Hint::own("ctrl+c", "quit"),
];

impl Agents {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let theme = app.theme();
        let title = Text::new(app, "").fg(theme.highlight_fg).bold().wrap(WrapMode::None);
        let bar = View::new(app).row().padding_x(1).bg(theme.highlight_bg).child(&title);
        let rows = View::new(app).column().grow(1.0).overflow(Overflow::Hidden);
        let keys = Text::new(app, "").fg(theme.muted).wrap(WrapMode::None);
        let view = View::new(app).column().grow(1.0).child(&bar).child(&rows).child(&keys);
        view.visible(false);
        named.clicked_in(&keys, Shown::Text);
        let window = Window::over(clicks, &view);
        Self { view, title, rows, keys, named, shown: Vec::new(), cursor: 0, window, theme, room: room.clone() }
    }

    /// Shows the agents of the thread `title`, `agents`, from the first.
    pub fn show(&mut self, app: &App, title: &str, agents: Vec<Agent>) {
        self.cursor = 0;
        self.window.to_first();
        self.view.visible(true);
        self.draw(app, title, agents);
    }

    pub fn hide(&mut self) {
        self.view.visible(false);
    }

    /// Acts on `key`, and says what the user chose by it, if anything.
    pub fn key(&mut self, key: &KeyEvent, back: bool) -> Option<Chosen> {
        let last = self.shown.len().saturating_sub(1);
        match () {
            () if key.matches("up") => self.cursor = self.cursor.saturating_sub(1),
            () if key.matches("down") => self.cursor = (self.cursor + 1).min(last),
            () if key.matches("escape") || back => return Some(Chosen::Back),
            () if key.matches("enter") => {
                return self.shown.get(self.cursor).and_then(|agent| agent.thread).map(Chosen::Open);
            }
            () if key.matches("x") => {
                let chosen = self.shown.get(self.cursor).filter(|agent| agent.stops);
                return chosen.and_then(|agent| agent.thread).map(Chosen::Stop);
            }
            () => {}
        }
        None
    }

    /// Puts the mark on `row`, if it is one of the rows drawn, as a click on it does, which then does what enter does
    /// there.
    pub fn point(&mut self, row: Clicked) -> Option<Pointed> {
        self.cursor = self.window.pointed(row)?;
        Some(Pointed::enter())
    }

    /// Draws the agents of the thread `title`, `agents`, as they stand now, keeping the row chosen where it can.
    pub fn draw(&mut self, app: &App, title: &str, agents: Vec<Agent>) {
        let row = |agent: &Agent| (agent.thread, agent.task);
        let chosen = self.shown.get(self.cursor).map(row);
        self.cursor = chosen.and_then(|chosen| agents.iter().position(|agent| row(agent) == chosen)).unwrap_or(0);
        self.cursor = self.cursor.min(agents.len().saturating_sub(1));
        self.shown = agents;
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        self.title.set_text(cut_end(app, &format!("Agents · {}", one_line(app, title)), inside));
        self.keys.set_text(self.named.row(app, KEYS.to_vec(), usize::from(width)));
        self.rows.clear();
        let theme = &self.theme;
        let room = usize::from(height).saturating_sub(2);
        let shown = self.window.show_with(self.shown.len(), room, self.cursor);
        if self.shown.is_empty() {
            self.rows.add(&Text::new(app, cut_end(app, "  No agents yet.", inside)).fg(theme.muted).padding_x(1));
        }
        for (at, agent) in self.shown.iter().enumerate().skip(shown.start).take(shown.len()) {
            let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            self.window.row(&view, at);
            let chosen = at == self.cursor;
            if chosen {
                view.bg(theme.surface);
            }
            let color = match agent.state {
                "asking" => theme.warning,
                "failed" => theme.error,
                "running" | "starting" => theme.foreground,
                _ => theme.muted,
            };
            let mut room = inside.saturating_sub(2 + STATE_COLUMNS);
            let runs_on = one_line(app, &agent.runs_on);
            let wants = 2 + columns(app, &runs_on);
            let shows_runs_on = room >= TITLE_LEAST + wants;
            if shows_runs_on {
                room -= wants;
            }
            let mark = Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None);
            view.add(&mark);
            view.add(&Text::new(app, agent.state).fg(color).width(STATE_COLUMNS as u16).wrap(WrapMode::None));
            let title = cut_end(app, &one_line(app, &agent.title), room);
            view.add(&Text::new(app, title).grow(1.0).wrap(WrapMode::None));
            if shows_runs_on {
                view.add(&Text::new(app, format!("  {runs_on}")).fg(theme.muted).wrap(WrapMode::None));
            }
            self.rows.add(&view);
        }
    }
}
