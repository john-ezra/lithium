//! The goal dialog, which `/goal` on its own puts up, as the terminal interface's does: it sets the agent's goal, or
//! saves, pauses, resumes or clears the goal the thread of the chat the user is in has, and on a new thread's page sets
//! the goal its first message starts with. What each choice sends is the client library's, in
//! [`lithium_client::goal`]; the chat's message box sends it, as a [`Word::Goal`], as it sends a `/goal` typed in full.

use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, KeyState, Opening, Place, View, Word};
use crate::keys::{Command, DialogKind, Hint, Owner};
use crate::look::{HAIRLINE, LINE, Look, MARGIN, TEXT, UNIT};
use crate::shown::Showing;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, Keystroke,
    MouseButton, ParentElement, Render, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use gpui_component::input::{Input, InputState};
use lithium_client::asking::THREAD_CHANGED;
use lithium_client::daemons::Page;
use lithium_client::data::{Goal as AgentGoal, GoalStatus, ItemId};
use lithium_client::goal::{self, Row};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::new_thread::NewThread;
use lithium_client::unsent::DraftOf;

/// What the dialog opened on, which it acts on only while the chat still shows it as it was.
#[derive(Clone, PartialEq)]
enum Target {
    New(Machine, Box<NewThread>),
    Thread(ThreadAt, Option<AgentGoal>),
}

impl Target {
    fn read(cx: &App) -> Option<Self> {
        let (chat, snapshot) = (Showing::global(cx).chat(cx), Daemons::global(cx).snapshot());
        match chat {
            Page::New(machine) => Some(Self::New(machine, Box::new(snapshot.new_thread().choices))),
            Page::Thread(at) => Some(Self::Thread(at, snapshot.thread(at)?.thread().goal.clone())),
        }
    }

    fn goal(&self) -> Option<&AgentGoal> {
        match self {
            Self::Thread(_, goal) => goal.as_ref(),
            Self::New(..) => None,
        }
    }
}

pub struct Goal {
    input: Entity<InputState>,
    /// What has the keys while a row under the field is chosen, so that nothing types in it.
    focus: FocusHandle,
    target: Option<Target>,
    row: Row,
    /// The turn running when it was put up, which a choice that stops it means to stop.
    turn: Option<ItemId>,
    refused: Option<&'static str>,
}

impl Goal {
    fn status(&self) -> Option<GoalStatus> {
        self.target.as_ref().and_then(Target::goal).map(|goal| goal.status)
    }

    fn running(cx: &App) -> Option<ItemId> {
        let at = Showing::global(cx).chat(cx).thread()?;
        Daemons::global(cx).snapshot().thread(at)?.thread().running_turn
    }

    fn choose(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        self.row = row;
        self.refused = None;
        match row {
            Row::Input => self.input.focus_handle(cx).focus(window, cx),
            _ => self.focus.focus(window, cx),
        }
        cx.notify();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.target.is_none() || self.target != Target::read(cx) {
            return self.refuse(THREAD_CHANGED, cx);
        }
        let turn = Self::running(cx);
        if turn.is_some() && turn != self.turn {
            return self.refuse(goal::TURN_STARTED, cx);
        }
        let typed = self.input.read(cx).value().to_string();
        match goal::command(self.row, self.target.as_ref().and_then(Target::goal), &typed) {
            Err(refused) => self.refuse(refused, cx),
            Ok(text) => {
                cx.emit(Ask::Close);
                if let Some(text) = text {
                    cx.emit(Ask::Say(Word::Goal(Showing::global(cx).chat(cx), text)));
                }
            }
        }
    }

    fn refuse(&mut self, refused: &'static str, cx: &mut Context<Self>) {
        self.refused = Some(refused);
        cx.notify();
    }
}

impl EventEmitter<Ask> for Goal {}

impl View for Goal {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Goal)];

    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let held = &keystroke.modifiers;
        let (plain, back) = (!held.modified(), held.shift && !(held.control || held.alt || held.platform));
        let rows = self.status().is_some();
        match keystroke.key.as_str() {
            "escape" if plain => cx.emit(Ask::Close),
            "enter" if plain => self.submit(cx),
            "up" if rows && plain => self.choose(self.row.up(), window, cx),
            "tab" if rows && back => self.choose(self.row.up(), window, cx),
            "down" | "tab" if rows && plain => self.choose(self.row.down(), window, cx),
            _ => {
                if self.refused.take().is_some() {
                    cx.notify();
                }
                return false;
            }
        }
        true
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        let mut hints = vec![Hint::own("enter", self.row.enter(self.status())), Hint::own("esc", "cancel")];
        if self.status().is_some() {
            hints.push(Hint::own("↑↓", "action"));
        }
        hints
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState { opened_by: Some(Command::Goal), ..KeyState::default() }
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        Some(match self.row {
            Row::Input => self.input.focus_handle(cx),
            _ => self.focus.clone(),
        })
    }

    /// Opens on the chat's goal, or on an objective the daemon did not take, to try again.
    fn opened(&mut self, _opening: &Opening, window: &mut Window, cx: &mut Context<Self>) {
        self.target = Target::read(cx);
        self.turn = Self::running(cx);
        let chat = Showing::global(cx).chat(cx);
        let of = chat.thread().map_or(DraftOf::New, DraftOf::Thread);
        let refused = Daemons::global(cx).snapshot().refused_action(of);
        let text = match goal::refused(refused.as_deref()) {
            Some(objective) => objective.to_owned(),
            None => self.target.as_ref().and_then(Target::goal).map(goal::objective).unwrap_or_default(),
        };
        self.input.update(cx, |input, cx| input.set_value(text, window, cx));
        self.choose(Row::Input, window, cx);
    }
}

impl Feature for Goal {
    const PLACE: Place = Place::Dialog;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            input: cx.new(|cx| InputState::new(window, cx)),
            focus: cx.focus_handle(),
            target: None,
            row: Row::Input,
            turn: None,
            refused: None,
        }
    }
}

impl Render for Goal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let status = self.status();
        let field = div()
            .border_b(HAIRLINE)
            .border_color(if self.row == Row::Input { colors.accent } else { colors.border })
            .pb(UNIT)
            .child(Input::new(&self.input).appearance(false));
        let row = |row: Row, cx: &mut Context<Self>| {
            let chosen = self.row == row;
            div()
                .id(row.named(status))
                .line_height(LINE)
                .px(UNIT * 2.)
                .cursor_pointer()
                .text_color(if chosen { colors.foreground } else { colors.muted })
                .when(chosen, |line| line.bg(colors.highlight))
                .on_click(cx.listener(move |this, _, window, cx| match this.row == row {
                    true => this.submit(cx),
                    false => this.choose(row, window, cx),
                }))
                .child(row.named(status))
        };
        let rows = status.is_some().then(|| [row(Row::Toggle, cx), row(Row::Clear, cx)]);
        let stops = self.row.stops(status, self.turn.is_some()).then_some(goal::STOPS);
        let said = self.refused.into_iter().chain(stops).collect::<Vec<_>>().join("\n");
        let body = div().px(MARGIN).pb(MARGIN).flex().flex_col().gap(UNIT * 2.);
        let body = body
            .child(field.on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if this.row != Row::Input {
                        this.choose(Row::Input, window, cx);
                    }
                }),
            ))
            .children(rows.into_iter().flatten())
            .when(!said.is_empty(), |panel| {
                panel.child(div().text_color(colors.warning).line_height(LINE).child(said))
            });
        dialog::frame(goal::title(status), None::<&str>, cx).text_size(TEXT).child(body)
    }
}
