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
use crate::look::{self, LINE, Look, MARGIN, UNIT};
use crate::shown::{PaneOf, Showing};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Context, EventEmitter, FocusHandle, InteractiveElement, IntoElement, Keystroke, ParentElement,
    Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Task, Window, div, px,
};
use lithium_client::agents::{
    self, Agent, AgentRow, AgentsChoice, AgentsList, KEYS, Lineage, NONE, PREVIOUS, UNREACHED, state_tone,
};
use lithium_client::client::{Notice, Part};
use lithium_client::machine::ThreadAt;
use std::time::Duration;

/// The width the state is said in, which holds its longest word.
const STATE: gpui::Pixels = px(132.);

/// The most its rows run down before they scroll.
const TALL: gpui::Pixels = px(480.);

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
        let title = snapshot.thread(at)?.thread().title().into_owned();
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
        let colors = Look::global(cx).colors;
        let chosen = at == self.list.cursor();
        let line = div()
            .id(("agent", at))
            .flex()
            .items_center()
            .gap(UNIT * 3.)
            .h(LINE + UNIT * 2.)
            .px(MARGIN)
            .whitespace_nowrap()
            .overflow_hidden()
            .cursor_pointer()
            .when(chosen, |line| line.bg(colors.highlight))
            .on_click(cx.listener(move |view, _, _, cx| {
                let choice = view.list.point(at);
                view.carry(choice, cx);
            }));
        let muted = |text: String| div().flex_none().text_color(colors.muted).child(text);
        match row {
            AgentRow::Agent(..) => {
                let Some(agent) = self.list.agent(row) else { return line.into_any_element() };
                self.agent(line, agent, cx)
            }
            AgentRow::Previous => {
                let agents = self.list.agents();
                let open = self.list.previous_open();
                let mark = if open { "▾" } else { "▸" };
                let failed = agents.failed();
                let failed = (failed > 0).then(|| div().text_color(colors.error).child(format!("{failed} failed")));
                let count = (!open).then(|| muted(agents.previous.len().to_string()));
                line.child(
                    div().flex_1().min_w_0().truncate().text_color(colors.muted).child(format!("{mark} {PREVIOUS}")),
                )
                .children(failed)
                .children(count)
                .into_any_element()
            }
            AgentRow::More(group) => {
                line.child(muted(format!("+ Show {} more", self.list.more(group)))).into_any_element()
            }
        }
    }

    /// How it stands, its title, and muted after it what it runs on and how long it ran.
    fn agent(&self, line: gpui::Stateful<gpui::Div>, agent: &Agent, cx: &App) -> AnyElement {
        let colors = Look::global(cx).colors;
        let state = self.list.state(agent);
        let muted = |text: String| div().flex_none().text_color(colors.muted).child(text);
        line.child(div().w(STATE).flex_none().text_color(look::tone(state_tone(state), cx)).child(state))
            .child(div().flex_1().min_w_0().truncate().child(look::one_line(&agent.title)))
            .child(muted(look::one_line(&agent.runs_on)))
            .children(agent.ran_for().map(muted))
            .into_any_element()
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
        let colors = Look::global(cx).colors;
        let heading = format!("{} · {}", self.list.agents().heading(), look::one_line(&title));
        let rows: Vec<AnyElement> =
            self.list.rows().to_vec().into_iter().enumerate().map(|(at, row)| self.row(at, row, cx)).collect();
        if std::mem::take(&mut self.follow) && !rows.is_empty() {
            self.scroll.scroll_to_item(self.list.cursor());
        }
        let none = rows.is_empty().then(|| dialog::said(NONE, cx));
        let note = self.list.note().map(|note| {
            div().px(MARGIN).line_height(LINE).text_color(colors.error).child(SharedString::from(note.to_owned()))
        });
        dialog::frame(heading, None::<String>, cx)
            .track_focus(&self.focus)
            .children(none)
            .child(
                div()
                    .id("agents")
                    .max_h(TALL)
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .flex()
                    .flex_col()
                    .children(rows),
            )
            .children(note)
            .child(div().h(MARGIN))
    }
}
