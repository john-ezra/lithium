//! First launch and the agent picker. The client library decides what to offer and how each choice works.

use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, Heard, Opening, Place, View};
use crate::keys::{Command, DialogKind, Hint, Owner};
use crate::look;
use crate::preferences;
use crate::shown::Showing;
use gpui::{
    App, Context, EventEmitter, IntoElement, Keystroke, ParentElement, Render, ScrollHandle,
    StatefulInteractiveElement, Styled, Window,
};
use lithium_client::client::{Notice, Outcome, Part, Snapshot, Ticket};
use lithium_client::daemons::Page;
use lithium_client::data::Account;
use lithium_client::link::DROPPED;
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::unsent::DraftOf;
use lithium_client::welcome::{self, FirstLaunch, Key, Next, Setup, Step, Welcome as Picker};

pub struct Welcome {
    state: Picker<Ticket>,
    scroll: ScrollHandle,
    launch: Launch,
}

enum Launch {
    Linking,
    FirstListing,
    Resuming,
    Done,
}

impl Welcome {
    fn accounts(&self, snapshot: &Snapshot) -> Vec<Account> {
        let offer = snapshot.offer(self.state.on());
        Picker::<Ticket>::listed(offer.as_ref().map_or(&[][..], |offer| &offer.accounts[..]))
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
                } else {
                    let name = snapshot.roster().paired_name(on);
                    if !matches!(preferences::setup(cx), Some(Setup::Permissions(place)) if place.machine == name) {
                        preferences::set_setup(Some(Setup::Workspace(name)), cx);
                    }
                    cx.emit(Ask::PutUp(Opening::ResumeSetup));
                }
            }
            Step::Close => {
                if self.state.first_launch() || matches!(self.launch, Launch::Resuming) {
                    preferences::set_setup(Some(Setup::Later), cx);
                }
                cx.emit(Ask::Close);
            }
            Step::Run(command) => cx.emit(Ask::Run(command)),
        }
        cx.notify();
        true
    }

    fn arrived(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.launch, Launch::FirstListing) {
            return;
        }
        let snapshot = Daemons::global(cx).snapshot();
        if !snapshot.list().listed.contains(&Machine::HERE) {
            return;
        }
        self.launch = Launch::Done;
        match preferences::setup(cx) {
            None | Some(Setup::Later) => return,
            Some(Setup::Workspace(_) | Setup::Permissions(_)) => {
                if Showing::global(cx).page().thread().is_none() {
                    cx.emit(Ask::PutUp(Opening::ResumeSetup));
                }
                return;
            }
            Some(Setup::Welcome) => {}
        }
        let offer = snapshot.offer(Machine::HERE);
        let first = FirstLaunch {
            plain: !snapshot.several_machines(),
            // The shell puts it up over no dialog the user opened.
            covered: false,
            any_project: snapshot.any_project(),
            any_thread: snapshot.list().threads.keys().any(|at| at.machine == Machine::HERE),
            runs_no_work: snapshot.roster().runs_no_work(Machine::HERE),
            accounts: offer.as_ref().map(|offer| &offer.accounts[..]),
        };
        let begins = first.begins();
        preferences::set_setup(begins.clone(), cx);
        if begins == Some(Setup::Welcome) {
            cx.emit(Ask::PutUp(Opening::Welcome { on: Machine::HERE, first: true }));
        }
    }

    /// Pairing can finish before the new machine lists its work. Resolve its name again on each launch.
    fn resume(&mut self, cx: &mut Context<Self>) {
        let Some(step @ (Setup::Workspace(_) | Setup::Permissions(_))) = preferences::setup(cx) else {
            return cx.emit(Ask::Close);
        };
        if Showing::global(cx).page().thread().is_some() {
            return cx.emit(Ask::Close);
        }
        let daemons = Daemons::global(cx);
        let snapshot = daemons.snapshot();
        let roster = snapshot.roster();
        let Some(on) = roster.of_paired(step.target()) else { return };
        let list = snapshot.list();
        if !list.listed.contains(&on) || !daemons.reaches(on) {
            if let Some(client) = daemons.client() {
                client.connect(on);
            }
            return;
        }
        let offer = snapshot.offer(on);
        let Some(next) = welcome::next(on, &list, offer.as_ref(), roster.hosts_projects(on)) else { return };
        if next == Next::Unavailable {
            preferences::set_setup(Some(Setup::Later), cx);
            return cx.emit(Ask::Close);
        }
        if next != Next::Agent
            && let Some(folder) = offer.and_then(|offer| step.permission_folder(&list, on, &offer))
        {
            // The client moves the new draft on its own thread. The chooser saves the folder it sees.
            let moving = snapshot.new_thread().choices.folder != folder;
            if moving || Showing::global(cx).page() != Page::New(on) {
                cx.emit(Ask::MoveNew { machine: on, folder });
            }
            if !moving {
                self.launch = Launch::Done;
                cx.emit(Ask::Run(Command::Mode));
            }
        } else {
            self.launch = Launch::Done;
            cx.emit(Ask::FirstWorkspace(on, next));
        }
    }
}

impl EventEmitter<Ask> for Welcome {}

impl View for Welcome {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Welcome)];

    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if matches!(self.launch, Launch::Resuming) {
            if keystroke.key == "escape" && !keystroke.modifiers.modified() {
                self.taken(Step::Close, cx);
            }
            return true;
        }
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
        if matches!(self.launch, Launch::Resuming) {
            return vec![Hint::own("esc", "skip for now")];
        }
        self.state.hints(&self.accounts(Daemons::global(cx).snapshot()))
    }

    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            // Decided as the daemon first answers, so that a launch it never answered leaves the next one first.
            Heard::Link
            | Heard::Notice(Notice::Changed(
                Part::List | Part::Offers | Part::Group | Part::Machines | Part::NewThread,
            )) => {
                if matches!(self.launch, Launch::Linking) && Daemons::global(cx).client().is_some() {
                    self.launch = Launch::FirstListing;
                }
                if matches!(self.launch, Launch::Resuming) {
                    self.resume(cx);
                } else {
                    self.arrived(cx);
                }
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
        if matches!(opening, Opening::ResumeSetup) {
            self.launch = Launch::Resuming;
            self.resume(cx);
            return cx.notify();
        }
        let Opening::Welcome { on, first } = *opening else { return cx.notify() };
        let snapshot = Daemons::global(cx).snapshot();
        self.state = Picker::open(on, first, snapshot.roster().hosts_projects(on));
        self.state.shown(&self.accounts(snapshot));
        self.scroll = ScrollHandle::new();
        cx.notify();
    }

    fn put_away(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        if matches!(self.launch, Launch::Resuming) {
            self.launch = Launch::Done;
        }
    }
}

impl Feature for Welcome {
    const PLACE: Place = Place::Dialog;

    fn new(_window: &mut Window, _cx: &mut Context<Self>) -> Self {
        Self { state: Picker::default(), scroll: ScrollHandle::new(), launch: Launch::Linking }
    }
}

impl Render for Welcome {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if matches!(self.launch, Launch::Resuming) {
            let step = preferences::setup(cx);
            let host =
                step.as_ref().and_then(Setup::target).map(look::one_line).unwrap_or_else(|| "this machine".to_owned());
            return dialog::frame("Resume setup", None::<&str>, cx)
                .child(dialog::said(format!("Waiting for {host}…"), cx))
                .into_any_element();
        }
        let snapshot = Daemons::global(cx).snapshot();
        let accounts = self.accounts(snapshot);
        let on = self.state.on();
        let name = snapshot.several_machines().then(|| snapshot.roster().name(on));
        let host = name.clone().unwrap_or_else(|| "this machine".to_owned());
        let cursor = self.state.cursor();
        // No choice here is one in force, so a row begins at the dialog's margin, where its title does, with no room
        // kept for the mark of one. The one Enter takes is lit.
        let rows = self.state.rows(&accounts).into_iter().enumerate().map(|(at, row)| {
            let beside = (!row.detail.is_empty()).then(|| row.detail.into());
            dialog::row(("choice", at), at == cursor, row.name, beside, cx).on_click(cx.listener(
                move |welcome, _, _, cx| {
                    welcome.state.point(at);
                    welcome.step(Key::Enter, cx);
                },
            ))
        });
        self.scroll.scroll_to_item(cursor);
        let rows = dialog::list("rows", &self.scroll).children(rows);
        let (said, tone) = self.state.said(&accounts, Daemons::global(cx).reaches(on), &host);
        let said = dialog::said(said, cx).text_color(look::tone(tone, cx));
        dialog::frame(self.state.title(name.as_deref()), None::<&str>, cx)
            .text_size(look::TEXT)
            .child(rows)
            .child(said)
            .into_any_element()
    }
}
