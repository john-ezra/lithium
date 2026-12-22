//! First launch and the agent picker. The client library decides what to offer and how each choice works.

use crate::choices::{self, Line};
use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, Heard, Opening, Place, View};
use crate::keys::{Command, DialogKind, Hint, Owner};
use crate::look;
use crate::preferences;
use crate::shown::Showing;
use gpui::{App, Context, EventEmitter, IntoElement, Keystroke, ParentElement, Render, ScrollHandle, Styled, Window};
use lithium_client::client::{Notice, Outcome, Part, Snapshot, Ticket};
use lithium_client::daemons::Page;
use lithium_client::data::Account;
use lithium_client::link::DROPPED;
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::unsent::DraftOf;
use lithium_client::welcome::{self, FirstLaunch, Key, Next, Step, Welcome as Setup};

pub(super) fn next(on: Machine, cx: &App) -> Option<Next> {
    let daemons = Daemons::global(cx);
    let snapshot = daemons.snapshot();
    if !snapshot.list().listed.contains(&on) {
        daemons.client()?.connect(on);
        return None;
    }
    if !daemons.reaches(on) {
        return None;
    }
    welcome::next(on, &snapshot.list(), snapshot.offer(on).as_ref(), snapshot.roster().hosts_projects(on))
}

pub struct Welcome {
    state: Setup<Ticket>,
    scroll: ScrollHandle,
    /// Whether this launch is the first of an app on this machine, once its daemon has first answered; and once this
    /// machine's daemon has listed what it has, whether setup was offered is settled and this is `Some(false)`.
    first: Option<bool>,
}

impl Welcome {
    fn accounts(&self, snapshot: &Snapshot) -> Vec<Account> {
        let offer = snapshot.offer(self.state.on());
        Setup::<Ticket>::listed(offer.as_ref().map_or(&[][..], |offer| &offer.accounts[..]))
    }

    fn step(&mut self, key: Key, cx: &mut Context<Self>) -> bool {
        let daemons = Daemons::global(cx);
        let on = self.state.on();
        let (accounts, up) = (self.accounts(daemons.snapshot()), daemons.reaches(on));
        let client = daemons.client();
        let step = self.state.key(key, &accounts, up, |change| Some(client?.change_account(on, change)));
        self.taken(step, cx)
    }

    fn taken(&mut self, step: Step, cx: &mut Context<Self>) -> bool {
        match step {
            Step::Passed => return false,
            Step::Took => {}
            Step::Enabled(on) => {
                let snapshot = Daemons::global(cx).snapshot();
                let shown = Showing::global(cx);
                let placed = snapshot.list().project_in(on, &snapshot.new_thread().choices.folder).is_some();
                if !preferences::permissions_due(cx) || shown.page() != Page::New(on) {
                    cx.emit(Ask::Close);
                } else if placed || shown.asked() || !snapshot.draft(DraftOf::New).is_empty() {
                    cx.emit(Ask::Run(Command::Mode));
                } else if let Some(next @ (Next::Folder | Next::Projects(_))) = next(on, cx) {
                    cx.emit(Ask::FirstWorkspace(on, next));
                } else {
                    cx.emit(Ask::Close);
                }
            }
            Step::Close => cx.emit(Ask::Close),
            Step::Run(command) => cx.emit(Ask::Run(command)),
        }
        cx.notify();
        true
    }

    /// On a first launch, once this machine's daemon has listed what it has, setup is offered where it has nothing yet.
    fn arrived(&mut self, cx: &mut Context<Self>) {
        let Some(true) = self.first else { return };
        let snapshot = Daemons::global(cx).snapshot();
        if !snapshot.list().listed.contains(&Machine::HERE) {
            return;
        }
        self.first = Some(false);
        let offer = snapshot.offer(Machine::HERE);
        let first = FirstLaunch {
            // The shell puts it up over no dialog the user opened.
            covered: false,
            any_project: snapshot.any_project(),
            any_thread: !snapshot.list().threads.is_empty(),
            controller: snapshot.roster().is_controller(Machine::HERE),
            accounts: offer.as_ref().map(|offer| &offer.accounts[..]),
        };
        preferences::set_permissions_due(first.offers() || first.controller, cx);
        if first.offers() {
            cx.emit(Ask::PutUp(Opening::Welcome { on: Machine::HERE, first: true }));
        }
    }
}

impl EventEmitter<Ask> for Welcome {}

impl View for Welcome {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Welcome)];

    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if keystroke.modifiers.modified() {
            return self.state.waiting();
        }
        let key = match keystroke.key.as_str() {
            "escape" => Key::Escape,
            "up" => Key::Up,
            "down" => Key::Down,
            "enter" => Key::Enter,
            _ => return self.state.waiting(),
        };
        self.step(key, cx)
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        self.state.hints(&self.accounts(Daemons::global(cx).snapshot()))
    }

    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            // Decided as the daemon first answers, so that a launch it never answered leaves the next one first.
            Heard::Link if self.first.is_none() && Daemons::global(cx).client().is_some() => {
                let initialized = crate::preferences::initialize(cx);
                let several = Daemons::global(cx).snapshot().several_machines();
                self.first = Some(initialized && !several);
                self.arrived(cx);
            }
            Heard::Link => {
                cx.notify();
            }
            Heard::Notice(Notice::Changed(Part::List | Part::Offers)) => {
                self.arrived(cx);
                cx.notify();
            }
            Heard::Notice(Notice::Answered { ticket, outcome, last: true }) => {
                let refused = match outcome {
                    Outcome::Response(Response::Refused(reason)) => Some(reason.clone()),
                    Outcome::Dropped | Outcome::NotSent(_) | Outcome::Ended => Some(DROPPED.to_owned()),
                    _ => None,
                };
                let step = self.state.heard(*ticket, refused);
                self.taken(step, cx);
            }
            _ => {}
        }
    }

    fn opened(&mut self, opening: &Opening, _window: &mut Window, cx: &mut Context<Self>) {
        let Opening::Welcome { on, first } = *opening else { return cx.notify() };
        let snapshot = Daemons::global(cx).snapshot();
        self.state = Setup::open(on, first, snapshot.roster().hosts_projects(on));
        self.state.shown(&self.accounts(snapshot));
        self.scroll = ScrollHandle::new();
        cx.notify();
    }
}

impl Feature for Welcome {
    const PLACE: Place = Place::Dialog;

    fn new(_window: &mut Window, _cx: &mut Context<Self>) -> Self {
        Self { state: Setup::default(), scroll: ScrollHandle::new(), first: None }
    }
}

impl Render for Welcome {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snapshot = Daemons::global(cx).snapshot();
        let accounts = self.accounts(snapshot);
        let on = self.state.on();
        let name = snapshot.several_machines().then(|| snapshot.roster().name(on));
        let host = name.clone().unwrap_or_else(|| "this machine".to_owned());
        let cursor = self.state.cursor();
        let lines = self.state.rows(&accounts).into_iter().enumerate().map(|(at, row)| Line::Choice {
            name: row.name,
            description: String::new(),
            chosen: false,
            on_cursor: at == cursor,
            beside: (!row.detail.is_empty()).then_some(row.detail),
        });
        let clicked = |welcome: &mut Self, at: usize, _: &mut Window, cx: &mut Context<Self>| {
            welcome.state.point(at);
            welcome.step(Key::Enter, cx);
        };
        let rows = choices::rows(lines.collect(), &self.scroll, true, clicked, cx);
        let (said, tone) = self.state.said(&accounts, Daemons::global(cx).reaches(on), &host);
        let said = dialog::said(said, cx).text_color(look::tone(tone, cx));
        dialog::frame(self.state.title(name.as_deref()), None::<&str>, cx)
            .text_size(look::TEXT)
            .child(rows)
            .child(said)
            .into_any_element()
    }
}
