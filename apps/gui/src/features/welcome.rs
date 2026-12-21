//! Choosing providers: on an app's first launch on this machine, the providers its daemon detects, each off until
//! chosen, with joining a group offered in their place and then what to do first; and on any machine whose new thread
//! has no provider to start with, its providers alone. What it lists, says and does with a key is the client library's,
//! in [`lithium_client::welcome`]; this decides on the first launch, draws the rows, and sends what is chosen.
//!
//! Before that, a first launch that finds no daemon running offers how to start one, as the client library's
//! [`lithium_client::startup`] says. Where the terminal interface ends after the offer, the app stays open, and links
//! once the daemon answers.

use crate::choices::{self, Line};
use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, Heard, Opening, Place, View};
use crate::keys::{DialogKind, Hint, Owner};
use crate::look::{self, LINE, MARGIN, UNIT};
use gpui::{
    App, AppContext, Context, Div, EventEmitter, IntoElement, Keystroke, ParentElement, Render, ScrollHandle,
    StatefulInteractiveElement, Styled, Window, div,
};
use lithium_client::client::{Notice, Outcome, Part, Snapshot, Ticket};
use lithium_client::data::Account;
use lithium_client::link::DROPPED;
use lithium_client::local::{Home, local_socket_path};
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::startup::{self, Offer, Startup};
use lithium_client::welcome::{FirstLaunch, Key, Step, Welcome as Setup};

pub struct Welcome {
    state: Setup<Ticket>,
    scroll: ScrollHandle,
    /// Whether this launch is the first of an app on this machine, once its daemon has first answered; and once this
    /// machine's daemon has listed what it has, whether setup was offered is settled and this is `Some(false)`.
    first: Option<bool>,
    /// How to start a daemon, while that is offered in place of setup.
    offer: Option<Offer>,
    /// Whether this launch has settled offering it, which it does once, as the first try finds no daemon.
    asked: bool,
    /// Whether the page says why the daemon could not be started, which goes once it answers.
    noted: bool,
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
            Step::Close => cx.emit(Ask::Close),
            Step::Run(command) => cx.emit(Ask::Run(command)),
        }
        cx.notify();
        true
    }

    /// Once, as the first try finds no daemon: how to start one, where this machine has never had one.
    fn offer_startup(&mut self, cx: &mut Context<Self>) {
        if self.asked || !Daemons::global(cx).absent() {
            return;
        }
        self.asked = true;
        let state = Home::of_this_user().ok().map(|home| home.userdata());
        if state.is_some_and(|state| startup::offered(&state).unwrap_or(false)) {
            cx.emit(Ask::PutUp(Opening::Startup));
        }
    }

    /// What the user chose: the service installed away from the drawing thread, the page saying why where it could
    /// not be; or the daemon left to be started by hand, which no later launch asks again.
    fn start(&mut self, chosen: Startup, cx: &mut Context<Self>) {
        self.offer = None;
        cx.emit(Ask::Close);
        match chosen {
            Startup::Automatic => {
                let installing = cx.background_spawn(async { startup::install_at(&local_socket_path()) });
                cx.spawn(async move |welcome, cx| {
                    let Err(reason) = installing.await else { return };
                    _ = welcome.update(cx, |welcome, cx| {
                        welcome.noted = true;
                        cx.emit(Ask::Note(reason));
                    });
                })
                .detach();
            }
            Startup::Manual => {
                let declined = Home::of_this_user().and_then(|home| startup::decline(&home.userdata()));
                if let Err(error) = declined {
                    self.noted = true;
                    cx.emit(Ask::Note(error.to_string()));
                }
            }
        }
    }

    fn offered_key(&mut self, key: startup::Key, cx: &mut Context<Self>) {
        let Some(offer) = &mut self.offer else { return };
        match offer.key(key) {
            startup::Step::Took => cx.notify(),
            startup::Step::Chose(chosen) => self.start(chosen, cx),
            startup::Step::Closed => {
                self.offer = None;
                cx.emit(Ask::Close);
            }
        }
    }

    /// How to start a daemon: what the service does, a row for each way, and what is said of the one under the cursor.
    fn offered(&self, offer: Offer, cx: &mut Context<Self>) -> Div {
        let rows = Startup::EVERY.into_iter().enumerate().map(|(at, choice)| {
            dialog::row(("startup", at), choice == offer.cursor(), choice.label(), None, cx).on_click(cx.listener(
                move |welcome, _, _, cx| {
                    let Some(offer) = &mut welcome.offer else { return };
                    if let startup::Step::Chose(chosen) = offer.point(at) {
                        welcome.start(chosen, cx);
                    }
                },
            ))
        });
        let said = div().px(MARGIN).pb(UNIT * 2.).line_height(LINE).child(startup::SAID);
        dialog::frame(startup::TITLE, None::<&str>, cx)
            .child(said)
            .children(rows)
            .child(dialog::said(offer.cursor().note(), cx).pt(UNIT * 3.).pb(MARGIN))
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
        if first.offers() {
            cx.emit(Ask::PutUp(Opening::Welcome { on: Machine::HERE, first: true }));
        }
    }
}

impl EventEmitter<Ask> for Welcome {}

impl View for Welcome {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Welcome)];

    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.offer.is_some() {
            let key = match keystroke.key.as_str() {
                _ if keystroke.modifiers.modified() => return true,
                "escape" => startup::Key::Escape,
                "up" => startup::Key::Up,
                "down" => startup::Key::Down,
                "enter" => startup::Key::Enter,
                _ => return true,
            };
            self.offered_key(key, cx);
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
            "space" => Key::Space,
            "j" => Key::Join,
            _ => return self.state.waiting(),
        };
        self.step(key, cx)
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        match self.offer {
            // The app stays open, so Escape puts the offer away where the terminal interface's exits.
            Some(_) => Offer::hints("close").to_vec(),
            None => self.state.hints(),
        }
    }

    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            // Decided as the daemon first answers, so that a launch it never answered leaves the next one first.
            Heard::Link if self.first.is_none() && Daemons::global(cx).client().is_some() => {
                if std::mem::take(&mut self.noted) {
                    cx.emit(Ask::ClearNotes);
                }
                // A daemon started by hand while it was offered answers the offer, which gives way to setup.
                if self.offer.take().is_some() {
                    cx.emit(Ask::Close);
                }
                let initialized = crate::preferences::initialize(cx);
                let several = Daemons::global(cx).snapshot().several_machines();
                self.first = Some(initialized && !several);
                self.arrived(cx);
            }
            Heard::Link => {
                self.offer_startup(cx);
                cx.notify();
            }
            Heard::Notice(Notice::Changed(Part::List | Part::Offers)) => {
                self.arrived(cx);
                cx.notify();
            }
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) => {
                let refused = match outcome {
                    Outcome::Response(Response::Refused(reason)) => Some(reason.clone()),
                    Outcome::Dropped => Some(DROPPED.to_owned()),
                    _ => None,
                };
                let step = self.state.heard(*ticket, refused);
                self.taken(step, cx);
            }
            _ => {}
        }
    }

    fn opened(&mut self, opening: &Opening, _window: &mut Window, cx: &mut Context<Self>) {
        self.offer = (*opening == Opening::Startup).then(Offer::default);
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
        Self {
            state: Setup::default(),
            scroll: ScrollHandle::new(),
            first: None,
            offer: None,
            asked: false,
            noted: false,
        }
    }
}

impl Render for Welcome {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(offer) = self.offer {
            return self.offered(offer, cx).into_any_element();
        }
        let snapshot = Daemons::global(cx).snapshot();
        let accounts = self.accounts(snapshot);
        let on = self.state.on();
        let name = snapshot.several_machines().then(|| snapshot.roster().name(on));
        let host = name.clone().unwrap_or_else(|| "this machine".to_owned());
        let cursor = self.state.cursor();
        let lines = self.state.rows(&accounts).into_iter().enumerate().map(|(at, row)| Line::Choice {
            name: row.name,
            description: row.detail,
            chosen: row.checked == Some(true),
            on_cursor: at == cursor,
            beside: None,
        });
        let clicked = |welcome: &mut Self, at: usize, _: &mut Window, cx: &mut Context<Self>| {
            let key = welcome.state.point(at);
            welcome.step(key, cx);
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
