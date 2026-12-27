//! The text generation model, put up from Settings as the terminal interface puts it up over its own: the providers
//! the page's machine writes with, and the models and options of the one that does. Escape goes back to Settings.
//! What it lists and what a choice takes are the client library's ([`lithium_client::writer`]); this draws it and
//! sends what is chosen.

use crate::choices::{self, Line};
use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, Heard, Opening, Place, SaidIn, View, Word};
use crate::keys::{self, DialogKind, Hint, Owner};
use crate::look::{TEXT, one_line};
use crate::shown::Showing;
use gpui::{
    App, Context, EventEmitter, FocusHandle, InteractiveElement, IntoElement, Keystroke, ParentElement, Render,
    ScrollHandle, Styled, Window,
};
use lithium_client::chooser::STAR;
use lithium_client::client::{Notice, Outcome, Part, Snapshot, Ticket};
use lithium_client::data::Account;
use lithium_client::link::DROPPED;
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::settings::Section;
use lithium_client::writer::{Chosen, Key, Row, WriterPicker};

pub struct Writer {
    focus: FocusHandle,
    picker: WriterPicker,
    scroll: ScrollHandle,
    saving: Option<Ticket>,
}

fn accounts(snapshot: &Snapshot, on: Machine) -> Vec<Account> {
    snapshot.offer(on).map(|offer| offer.accounts).unwrap_or_default()
}

impl Writer {
    fn take(&mut self, key: Key, cx: &mut Context<Self>) {
        let daemons = Daemons::global(cx);
        let (snapshot, on) = (daemons.snapshot(), self.picker.on());
        match self.picker.key(key, snapshot, &accounts(snapshot, on)) {
            None => {}
            Some(Chosen::Back) => cx.emit(Ask::PutUp(Opening::Settings(Section::Providers))),
            Some(Chosen::Chose(writer)) => {
                if let Some(client) = daemons.client().filter(|_| snapshot.up(on)) {
                    self.saving = Some(client.set_writer(on, writer));
                } else {
                    self.picker.refused(DROPPED.to_owned());
                }
            }
        }
        cx.notify();
    }
}

impl EventEmitter<Ask> for Writer {}

impl View for Writer {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Writer)];

    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if keys::press(keystroke, false).is_some_and(|press| press.matches(STAR)) {
            let Some((on, agent, id)) = self.picker.starring() else { return false };
            if let Some(client) = Daemons::global(cx).client() {
                client.toggle_favorite(on, agent, id);
            }
            return true;
        }
        if keystroke.modifiers.modified() {
            return false;
        }
        let key = match keystroke.key.as_str() {
            "escape" => Key::Escape,
            "up" => Key::Up,
            "down" => Key::Down,
            "enter" => Key::Enter,
            _ => return false,
        };
        self.take(key, cx);
        true
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        self.picker.hints(Daemons::global(cx).snapshot())
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    /// Takes the writer as its daemon tells of it anew, and draws again as the models are listed.
    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Answered { ticket, outcome, last: true }) if self.saving == Some(*ticket) => {
                self.saving = None;
                let reason = match outcome {
                    Outcome::Response(Response::Refused(reason)) => reason.clone(),
                    Outcome::Dropped | Outcome::NotSent(_) => DROPPED.to_owned(),
                    _ => return,
                };
                if self.focus.is_focused(window) {
                    self.picker.refused(reason);
                    cx.notify();
                } else {
                    cx.emit(Ask::Say(Word::Say(SaidIn::Settings, reason)));
                }
            }
            Heard::Notice(Notice::Changed(Part::Offers)) if self.focus.is_focused(window) => {
                let daemons = Daemons::global(cx);
                let on = self.picker.on();
                let snapshot = daemons.snapshot();
                if let Some(told) = snapshot.offer(on).and_then(|offer| offer.writer)
                    && let Some(agent) = self.picker.told(told)
                    && snapshot.up(on)
                    && let Some(client) = daemons.client()
                {
                    client.refresh_models(on, agent.to_owned());
                }
                cx.notify();
            }
            Heard::Notice(Notice::Changed(Part::Models | Part::Machines)) => cx.notify(),
            _ => {}
        }
    }

    fn opened(&mut self, _opening: &Opening, _window: &mut Window, cx: &mut Context<Self>) {
        let on = Showing::global(cx).machine();
        let daemons = Daemons::global(cx);
        let snapshot = daemons.snapshot();
        let told = snapshot.offer(on).and_then(|offer| offer.writer);
        self.picker.show(on, told, snapshot);
        if snapshot.up(on)
            && let (Some(client), Some(agent)) = (daemons.client(), self.picker.agent())
        {
            client.refresh_models(on, agent.to_owned());
        }
        self.scroll = ScrollHandle::new();
        cx.notify();
    }
}

impl Feature for Writer {
    const PLACE: Place = Place::Dialog;

    fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle(), picker: WriterPicker::default(), scroll: ScrollHandle::new(), saving: None }
    }
}

impl Render for Writer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snapshot = Daemons::global(cx).snapshot().clone();
        let on = self.picker.on();
        let named = snapshot.several_machines().then(|| {
            let machines = snapshot.machines().into_iter();
            machines.filter(|state| state.machine == on).map(|state| one_line(&state.name)).next().unwrap_or_default()
        });
        let lines = self
            .picker
            .rows(&snapshot, &accounts(&snapshot, on))
            .into_iter()
            .map(|row| match row {
                Row::Heading(heading) => Line::Heading(one_line(&heading)),
                Row::Said(said) => Line::Said(said),
                Row::Choice { choice, name, description, chosen } => Line::Choice {
                    on_cursor: self.picker.on_cursor(&choice),
                    name: one_line(&name),
                    description: one_line(&description),
                    beside: None,
                    chosen,
                },
            })
            .collect();
        let clicked = |writer: &mut Self, at: usize, _: &mut Window, cx: &mut Context<Self>| {
            writer.picker.point(at, Daemons::global(cx).snapshot());
            writer.take(Key::Enter, cx);
        };
        let rows = choices::rows(lines, &self.scroll, true, clicked, cx);
        dialog::frame(self.picker.title(named.as_deref()), None::<&str>, cx)
            .text_size(TEXT)
            .track_focus(&self.focus)
            .child(rows)
    }
}
