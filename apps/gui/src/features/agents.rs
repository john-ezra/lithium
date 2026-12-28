//! The agents' view, put up by its key over the page: the thread the page's thread was delegated or forked from and
//! its side chats, the agents it delegated to that still run, and, behind a row that opens them, those that ended, as
//! the terminal interface lists them. Enter opens a subagent's conversation in a pane beside the thread, or the thread
//! it came from in its place; Ctrl+Enter opens any as the page's thread; X stops one still running. Which agents show,
//! in what order, how each stands and what each key does are the client library's, in [`lithium_client::agents`]; this
//! draws them and sends what they ask.

use crate::conversation::now_ms;
use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, Heard, KeyState, Opening, Place, View};
use crate::keys::{self, Command, DialogKind, Hint, Owner};
use crate::look::{self, Look, UNIT};
use crate::parts::{self, Icon, Lit};
use crate::shown::{PaneOf, Showing};
use gpui::{
    AnyElement, App, Context, Div, EventEmitter, FocusHandle, InteractiveElement, IntoElement, Keystroke,
    ParentElement, Render, ScrollHandle, StatefulInteractiveElement, Styled, Task, Window, div, px,
};
use lithium_client::agents::{
    self, Agent, AgentRow, AgentsChoice, AgentsList, KEYS, Lineage, NONE, PREVIOUS, UNREACHED, state_tone,
};
use lithium_client::client::{Notice, Part};
use lithium_client::machine::ThreadAt;
use std::time::Duration;

/// The width the state is said in, which holds its longest word.
const STATE: gpui::Pixels = px(132.);

pub struct Agents {
    focus: FocusHandle,
    list: AgentsList,
    scroll: ScrollHandle,
    /// Whether the row under the cursor is to scroll into view when next drawn.
    follow: bool,
    /// While it is up, a tick each second, so that how long each agent has run keeps counting.
    ticking: Option<Task<()>>,
}

impl Agents {
    /// The page's thread, whose agents show.
    fn thread(cx: &App) -> Option<ThreadAt> {
        Showing::global(cx).page().thread()
    }

    /// The agents of the page's thread as the library holds them now, with its title.
    fn lineage(cx: &App) -> Option<(String, Lineage)> {
        let at = Self::thread(cx)?;
        let snapshot = Daemons::global(cx).snapshot();
        let title = agents::thread_title(&snapshot.thread(at)?.thread());
        Some((title, snapshot.lineage(at, now_ms() / 1000)?))
    }

    /// What a key or a click chose, carried out.
    fn carry(&mut self, choice: Option<AgentsChoice>, cx: &mut Context<Self>) {
        self.follow = true;
        cx.notify();
        let Some(choice) = choice else { return };
        let client = Daemons::global(cx).client();
        match choice {
            AgentsChoice::Back => cx.emit(Ask::Close),
            AgentsChoice::Open(at) => {
                cx.emit(Ask::Close);
                cx.emit(Ask::Open(at));
            }
            AgentsChoice::OpenBeside(at) => {
                cx.emit(Ask::Close);
                cx.emit(Ask::OpenPane(PaneOf::Child(at)));
            }
            AgentsChoice::Stop(at) => {
                if let Some(client) = client.filter(|_| Daemons::global(cx).reaches(at.machine)) {
                    client.stop_thread(at);
                }
            }
            AgentsChoice::StopSubagent(task) => {
                let shown = Self::thread(cx).filter(|at| Daemons::global(cx).reaches(at.machine));
                match (shown, client) {
                    (Some(at), Some(client)) => _ = client.stop_subagent(at, task),
                    _ => self.list.not_stopped(task, UNREACHED),
                }
            }
        }
    }

    fn row(&self, at: usize, row: AgentRow, cx: &mut Context<Self>) -> AnyElement {
        let on = dialog::lit(at == self.list.cursor());
        let line = div().flex().items_center().gap(UNIT * 3.);
        let line = match row {
            AgentRow::Agent(..) => match self.list.agent(row) {
                Some(agent) => self.agent(line, agent, on, cx),
                None => line,
            },
            AgentRow::Previous => {
                let open = self.list.previous_open();
                let fold = parts::icon(if open { Icon::Unfolded } else { Icon::Folded }, on.quiet(cx));
                let said = self.list.agents().previous_said(open).into_iter();
                let said =
                    said.map(|(said, tone)| dialog::beside(said, on, cx).flex_none().text_color(look::tone(tone, cx)));
                let name = div().flex_1().min_w_0().truncate().text_color(on.quiet(cx)).child(PREVIOUS);
                line.gap(UNIT * 2.).child(fold).child(name).children(said)
            }
            AgentRow::More(group) => line.text_color(on.quiet(cx)).child(self.list.more_said(group)),
        };
        dialog::row(("agent", at), on, line, None, cx)
            .on_click(cx.listener(move |view, _, _, cx| {
                let choice = view.list.point(at);
                view.carry(choice, cx);
            }))
            .into_any_element()
    }

    /// How it stands, its title, and quiet after it what it runs on and how long it ran.
    fn agent(&self, line: Div, agent: &Agent, on: Lit, cx: &App) -> Div {
        let state = self.list.state(agent);
        let quiet = |text: String| dialog::beside(text, on, cx).flex_none();
        line.child(div().w(STATE).flex_none().text_color(look::tone(state_tone(state), cx)).child(state))
            .child(div().flex_1().min_w_0().truncate().child(look::one_line(&agent.title)))
            .child(quiet(look::one_line(&agent.runs_on)))
            .children(agent.ran_for().map(quiet))
    }

    /// While it is up, it is drawn again each second.
    fn tick(&mut self, cx: &mut Context<Self>) {
        self.ticking = Some(cx.spawn(async move |agents, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if agents.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
    }
}

impl EventEmitter<Ask> for Agents {}

impl View for Agents {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Agents)];

    fn available(&self, _command: Command, cx: &App) -> bool {
        Self::thread(cx).is_some()
    }

    fn run(&mut self, _command: Command, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Agents)));
    }

    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(press) = keys::press(keystroke, false) else { return false };
        let choice = self.list.key(&press, false);
        self.carry(choice, cx);
        true
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        KEYS.to_vec()
    }

    /// Its key puts it away again.
    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState { opened_by: Some(Command::Agents), ..KeyState::default() }
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    /// Drawn again as the thread, its children or the list move. Why a subagent did not stop is said in the view
    /// while it is up for that thread, and else on the thread's page.
    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        let up = self.focus.is_focused(window);
        match heard {
            Heard::Notice(Notice::NotStopped { at, task, reason }) => {
                if up && Self::thread(cx) == Some(*at) {
                    self.list.not_stopped(*task, reason);
                    cx.notify();
                } else {
                    cx.emit(Ask::Tell(*at, agents::not_stopped(reason)));
                }
            }
            Heard::Notice(Notice::Thread(_) | Notice::Changed(Part::List | Part::Machines | Part::Models))
            | Heard::Shown
            | Heard::Link
                if up =>
            {
                cx.notify();
            }
            _ => {}
        }
        if !up {
            self.ticking = None;
        }
    }

    fn opened(&mut self, opening: &Opening, _window: &mut Window, cx: &mut Context<Self>) {
        self.list.show(Self::lineage(cx).map(|(_, lineage)| lineage).unwrap_or_default());
        if let Opening::Agents(group) = opening {
            self.list.show_whole(*group);
        }
        (self.scroll, self.follow) = (ScrollHandle::new(), true);
        self.tick(cx);
        cx.notify();
    }
}

impl Feature for Agents {
    const PLACE: Place = Place::Dialog;

    fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        Self { focus, list: AgentsList::default(), scroll: ScrollHandle::new(), follow: false, ticking: None }
    }
}

impl Render for Agents {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, lineage) = Self::lineage(cx).unwrap_or_default();
        self.list.follow(lineage);
        let heading = self.list.title(&look::one_line(&title));
        let rows: Vec<AnyElement> =
            self.list.rows().to_vec().into_iter().enumerate().map(|(at, row)| self.row(at, row, cx)).collect();
        if std::mem::take(&mut self.follow) && !rows.is_empty() {
            self.scroll.scroll_to_item(self.list.cursor());
        }
        let none = rows.is_empty().then(|| dialog::said(NONE, cx));
        let note = self
            .list
            .note()
            .map(|note| dialog::said(note.to_owned(), cx).pt_0().text_color(Look::global(cx).colors.error));
        dialog::frame(heading, None::<String>, cx)
            .track_focus(&self.focus)
            .children(none)
            .child(dialog::list("agents", &self.scroll).children(rows))
            .children(note)
    }
}
