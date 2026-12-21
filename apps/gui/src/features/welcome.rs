//! The welcome, as the terminal interface shows it: a machine's providers to enable, chosen with Space and enabled
//! together with Enter, put up where a new thread has none to start on. What it lists, what a key does and what it
//! says is the client library's [`lithium_client::welcome`]; this draws it and sends what it asks to.

use crate::choices::{self, Line};
use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, Heard, Opening, Place, View};
use crate::keys::{DialogKind, Hint, Owner};
use crate::look::{Look, TEXT};
use gpui::{
    App, Context, EventEmitter, FocusHandle, InteractiveElement, IntoElement, Keystroke, ParentElement, Render,
    ScrollHandle, Styled, Window, prelude::FluentBuilder,
};
use lithium_client::client::{Notice, Outcome, Ticket};
use lithium_client::daemons::DaemonOffer;
use lithium_client::response::Response;
use lithium_client::welcome::{self, Answered, Key, Welcomed};

pub struct Welcome {
    focus: FocusHandle,
    welcome: welcome::Welcome<Ticket>,
    scroll: ScrollHandle,
}

/// What the welcome reads of its machine: what its daemon offers, whether the link to it is up, and its name where
/// the group has others.
fn machine(on: lithium_client::machine::Machine, cx: &App) -> (Option<DaemonOffer>, bool, Option<String>) {
    let snapshot = Daemons::global(cx).snapshot();
    let named = snapshot.several_machines().then(|| {
        let machines = snapshot.machines().into_iter();
        machines.filter(|state| state.machine == on).map(|state| state.name).next().unwrap_or_default()
    });
    (snapshot.offer(on), snapshot.up(on), named)
}

impl Welcome {
    fn take(&mut self, key: Key, cx: &mut Context<Self>) {
        let on = self.welcome.on();
        let (offer, up, _) = machine(on, cx);
        let client = Daemons::global(cx).client();
        let mut send = |change| client.as_ref().map(|client| client.change_account(on, change));
        let welcomed = self.welcome.key(key, offer.as_ref(), up, &mut send);
        self.outcome(welcomed, cx);
    }

    fn outcome(&mut self, welcomed: Welcomed, cx: &mut Context<Self>) {
        match welcomed {
            Welcomed::Took | Welcomed::Passed => {}
            Welcomed::Close => cx.emit(Ask::Close),
            Welcomed::Run(command) => cx.emit(Ask::Run(command)),
        }
        cx.notify();
    }
}

impl EventEmitter<Ask> for Welcome {}

impl View for Welcome {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Welcome)];

    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if keystroke.modifiers.modified() {
            return false;
        }
        let key = match keystroke.key.as_str() {
            "escape" => Key::Escape,
            "up" => Key::Up,
            "down" => Key::Down,
            "enter" => Key::Enter,
            "space" => Key::Toggle,
            "j" => Key::Join,
            _ => return false,
        };
        self.take(key, cx);
        true
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        self.welcome.hints()
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    /// Drawn again as the daemon lists its providers anew, and as each change asked is answered.
    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Changed(
                lithium_client::client::Part::Offers | lithium_client::client::Part::Machines,
            )) => {
                cx.notify();
            }
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) => {
                let answer = match outcome {
                    Outcome::Response(Response::Refused(reason)) => Answered::Refused(reason.clone()),
                    Outcome::Dropped | Outcome::NotSent(_) => Answered::Dropped,
                    _ => Answered::Done,
                };
                if let Some(welcomed) = self.welcome.answered(ticket, answer) {
                    self.outcome(welcomed, cx);
                }
            }
            _ => {}
        }
    }

    fn opened(&mut self, opening: &Opening, _window: &mut Window, cx: &mut Context<Self>) {
        let Opening::Providers(on) = opening else { return };
        self.welcome.open(*on, false, false);
        self.welcome.shown(machine(*on, cx).0.as_ref());
        self.scroll = ScrollHandle::new();
        cx.notify();
    }
}

impl Feature for Welcome {
    const PLACE: Place = Place::Dialog;

    fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle(), welcome: welcome::Welcome::default(), scroll: ScrollHandle::new() }
    }
}

impl Render for Welcome {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (offer, up, named) = machine(self.welcome.on(), cx);
        let cursor = self.welcome.cursor();
        let actions = self.welcome.actions().iter().map(|action| (action.title.to_owned(), String::new(), false));
        let providers = self.welcome.providers(offer.as_ref()).into_iter().map(|p| (p.name, p.detail, p.on));
        let lines = actions
            .chain(providers)
            .enumerate()
            .map(|(at, (name, description, chosen))| Line::Choice {
                name,
                description,
                beside: None,
                chosen,
                on_cursor: at == cursor,
            })
            .collect();
        let clicked = |welcome: &mut Self, at: usize, _: &mut Window, cx: &mut Context<Self>| {
            let key = welcome.welcome.point(at);
            welcome.take(key, cx);
        };
        let rows = choices::rows(lines, &self.scroll, true, clicked, cx);
        let note = self.welcome.note(offer.as_ref(), up, named.as_deref());
        let colors = Look::global(cx).colors;
        let said = dialog::said(note.said, cx).when(note.fault, |said| said.text_color(colors.error));
        dialog::frame(self.welcome.title(named.as_deref()), None::<&str>, cx)
            .text_size(TEXT)
            .track_focus(&self.focus)
            .child(rows)
            .child(said)
    }
}
