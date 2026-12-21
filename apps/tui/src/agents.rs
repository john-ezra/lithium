use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Ask, Context, Feature, Model};
use crate::fit::{columns, cut_end, one_line};
use crate::frame::Room;
use crate::keys_line::KeysLine;
use crate::window::Window;
pub use lithium_client::agents::{Agent, AgentGroup, FIRST_SHOWN, Lineage, PREVIOUS, not_stopped};
use lithium_client::agents::{AgentRow, AgentsChoice, AgentsList, HERE, KEYS, NONE, UNREACHED, state_tone};
use lithium_client::keys::{Command, DialogKind, Hint};
use lithium_client::machine::ThreadAt;
use lithium_client::panes::Companion;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

pub struct Agents {
    pub view: View,
    title: Text,
    rows: View,
    note: Text,
    keys: Text,
    pub named: KeysLine,
    list: AgentsList,
    window: Window<usize>,
    room: Room,
}

/// Its longest word and a gap.
const STATE_COLUMNS: usize = 12;

/// [`lithium_client::agents::elapsed_short`] is at most four below a thousand hours.
const ELAPSED_COLUMNS: usize = 4;

/// A title is cut to this before what its agent runs on gives way to it.
const TITLE_LEAST: usize = 12;

impl Agents {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let note = Text::new(app, "").padding_x(1).wrap(WrapMode::None);
        note.visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let view = dialog::content(app, &title, None, &View::new(app).column().child(&rows).child(&note), &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self { view, title, rows, note, keys, named, list: AgentsList::default(), window, room: room.clone() }
    }

    pub fn show(&mut self, app: &App, title: &str, agents: Lineage) {
        self.list.show(agents.clone());
        self.window.to_first();
        self.view.visible(true);
        self.draw(app, title, agents);
    }

    pub fn not_stopped(&mut self, task: u32, reason: &str) {
        self.list.not_stopped(task, reason);
    }

    pub fn key(&mut self, key: &KeyEvent, back: bool) -> Option<AgentsChoice> {
        self.list.key(&crate::keys::press(key), back)
    }

    /// Shows every agent of the group, none behind a row that counts them, with the mark where the group starts.
    pub fn show_whole(&mut self, group: AgentGroup) {
        self.list.show_whole(group);
    }

    pub fn draw(&mut self, app: &App, title: &str, agents: Lineage) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
        self.note.fg(theme.error);
        self.list.follow(agents);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let heading = self.list.agents().heading();
        self.title.set_text(cut_end(app, &format!("{heading} · {}", one_line(app, title)), inside));
        self.keys.set_text(self.named.row(app, KEYS.to_vec(), usize::from(width)));
        let note = self.list.note();
        self.note.visible(note.is_some());
        self.note.set_text(cut_end(app, &one_line(app, note.unwrap_or_default()), inside));
        self.rows.clear();
        let drawn = self.list.rows().to_vec();
        let room = usize::from(height).saturating_sub(1 + self.named.rows() + usize::from(note.is_some()));
        let shown = self.window.show_with(drawn.len(), room, self.list.cursor());
        if drawn.is_empty() {
            let none = Text::new(app, cut_end(app, &format!("  {NONE}"), inside)).fg(theme.muted).padding_x(1);
            self.rows.add(&none);
        }
        for (at, row) in drawn.iter().enumerate().skip(shown.start).take(shown.len()) {
            let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            self.window.row(&view, at);
            let chosen = at == self.list.cursor();
            if chosen {
                view.bg(theme.highlight_bg);
            }
            let mark = Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None);
            view.add(&mark);
            let room = inside.saturating_sub(2);
            match *row {
                AgentRow::Agent(..) => {
                    if let Some(agent) = self.list.agent(*row) {
                        self.agent_row(app, &view, agent, room);
                    }
                }
                AgentRow::Previous => self.previous_row(app, &view, room),
                AgentRow::More(group) => {
                    let more = cut_end(app, &format!("+ Show {} more", self.list.more(group)), room);
                    view.add(&Text::new(app, more).fg(theme.muted).wrap(WrapMode::None));
                }
            }
            self.rows.add(&view);
        }
    }

    fn agent_row(&self, app: &App, view: &View, agent: &Agent, room: usize) {
        let theme = app.theme();
        let state = self.list.state(agent);
        let color = crate::theme::toned(&theme, state_tone(state));
        let mut room = room.saturating_sub(STATE_COLUMNS);
        let mut shows = |part: &str| {
            let wants = 2 + columns(app, part);
            let shows = !part.is_empty() && room >= TITLE_LEAST + wants;
            if shows {
                room -= wants;
            }
            shows
        };
        // Kept on rows without a time, so that what runs on lines up above it.
        let ran = format!("{:>ELAPSED_COLUMNS$}", agent.ran_for().unwrap_or_default());
        let shows_ran = shows(&ran);
        let runs_on = one_line(app, &agent.runs_on);
        let shows_runs_on = shows(&runs_on);
        view.add(&Text::new(app, state).fg(color).width(STATE_COLUMNS as u16).wrap(WrapMode::None));
        let title = cut_end(app, &one_line(app, &agent.title), room);
        view.add(&Text::new(app, title).grow(1.0).wrap(WrapMode::None));
        for (part, shows) in [(runs_on, shows_runs_on), (ran, shows_ran)] {
            if shows {
                view.add(&Text::new(app, format!("  {part}")).fg(theme.muted).wrap(WrapMode::None));
            }
        }
    }

    fn previous_row(&self, app: &App, view: &View, room: usize) {
        let theme = app.theme();
        let agents = self.list.agents();
        let failed = match agents.failed() {
            0 => String::new(),
            failed => format!("{failed} failed"),
        };
        let open = self.list.previous_open();
        let count = if open { String::new() } else { agents.previous.len().to_string() };
        let right = [failed.as_str(), count.as_str()].iter().map(|part| columns(app, part)).sum::<usize>();
        let mark = if open { "▾" } else { "▸" };
        let line = cut_end(app, &format!("{mark} {PREVIOUS}"), room.saturating_sub(right + 4));
        view.add(&Text::new(app, line).fg(theme.muted).grow(1.0).wrap(WrapMode::None));
        if !failed.is_empty() {
            view.add(&Text::new(app, format!("  {failed}")).fg(theme.error).wrap(WrapMode::None));
        }
        if !count.is_empty() {
            view.add(&Text::new(app, format!("  {count}")).fg(theme.muted).wrap(WrapMode::None));
        }
    }
}

impl Dialog for Agents {
    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        (HERE, self.named.all())
    }

    fn opened_by(&self) -> Option<Command> {
        Some(Command::Agents)
    }

    fn about_the_thread(&self) -> bool {
        true
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        let (title, agents) = around.agents().unwrap_or_default();
        self.show(app, &title, agents);
    }

    fn key(&mut self, _: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        match Agents::key(self, key, back) {
            Some(AgentsChoice::Open(thread)) => {
                around.open(thread);
                DialogOutcome::Took
            }
            Some(AgentsChoice::OpenBeside(thread)) => {
                around.queue(Ask::OpenPane(Companion::Child(thread)));
                DialogOutcome::Took
            }
            Some(AgentsChoice::Stop(thread)) if around.up(thread.machine) => {
                _ = around.daemons().stop_thread(thread);
                DialogOutcome::Took
            }
            Some(AgentsChoice::StopSubagent(task)) => {
                let (on, shown) = (around.on(), around.thread().map(|thread| thread.id));
                let sent = shown.is_some_and(|thread| {
                    around.up(on) && around.daemons().stop_subagent(ThreadAt::new(on, thread), task).is_ok()
                });
                if !sent {
                    self.not_stopped(task, UNREACHED);
                }
                DialogOutcome::Took
            }
            Some(AgentsChoice::Back) => {
                around.close();
                DialogOutcome::Took
            }
            _ => DialogOutcome::Took,
        }
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        self.list.choose(self.window.pointed(row)?);
        Some(PointerAction::enter())
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        let (title, agents) = around.agents().unwrap_or_default();
        Agents::draw(self, app, &title, agents);
    }
}

impl Feature for Agents {
    fn available(&self, _: &App, _: Command, model: &Model) -> bool {
        model.shown().is_some()
    }

    fn run(&mut self, _: &App, _: Command, cx: &mut dyn Context) {
        cx.cover(DialogKind::Agents);
    }
}
