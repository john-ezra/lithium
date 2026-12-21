//! The text generation model, put up from Settings as the terminal interface puts it up over its own: the providers
//! the page's machine writes with, and the models and options of the one that does. Escape goes back to Settings.
//! What it lists and what a choice takes are the client library's ([`lithium_client::writer`]); this draws it and
//! sends what is chosen.

use crate::choices::{self, Line};
use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, Heard, Opening, Place, View};
use crate::keys::{DialogKind, Hint, Owner};
use crate::look::{TEXT, one_line};
use crate::shown::Showing;
use gpui::{
    App, Context, EventEmitter, FocusHandle, InteractiveElement, IntoElement, Keystroke, ParentElement, Render,
    ScrollHandle, Styled, Window,
};
use lithium_client::client::{Notice, Part, Snapshot};
use lithium_client::data::Account;
use lithium_client::machine::Machine;
use lithium_client::settings::Section;
use lithium_client::writer::{Chosen, Key, Row, WriterPicker};

pub struct Writer {
    focus: FocusHandle,
    picker: WriterPicker,
    scroll: ScrollHandle,
}

fn accounts(snapshot: &Snapshot, on: Machine) -> Vec<Account> {
    snapshot.offer(on).map(|offer| offer.accounts).unwrap_or_default()
}

impl Writer {
    fn take(&mut self, key: Key, cx: &mut Context<Self>) {
        let daemons = Daemons::global(cx);
        let (snapshot, on, agent) = (daemons.snapshot(), self.picker.on(), self.picker.agent());
        match self.picker.key(key, snapshot, &accounts(snapshot, on)) {
            None => {}
            Some(Chosen::Back) => cx.emit(Ask::PutUp(Opening::Settings(Section::Providers))),
            Some(Chosen::Chose(writer)) => {
                if let Some(client) = daemons.client().filter(|_| snapshot.up(on)) {
                    if agent.as_ref() != Some(&writer.agent) {
                        client.refresh_models(on, writer.agent.clone());
                    }
                    client.set_writer(on, writer);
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
        if keystroke.modifiers.modified() {
            return false;
        }
        let key = match keystroke.key.as_str() {
            "escape" => Key::Escape,
            "up" => Key::Up,
            "down" => Key::Down,
            "enter" => Key::Enter,
            "f" => {
                let Some((on, agent, id)) = self.picker.starring() else { return false };
                if let Some(client) = Daemons::global(cx).client() {
                    client.toggle_favorite(on, agent, id);
                }
                return true;
            }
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
    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Changed(Part::Offers)) => {
                let offer = Daemons::global(cx).snapshot().offer(self.picker.on());
                if let Some(told) = offer.and_then(|offer| offer.writer) {
                    self.picker.told(told);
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
        if self.picker.offered()
            && snapshot.up(on)
            && let (Some(client), Some(agent)) = (daemons.client(), self.picker.agent())
        {
            client.refresh_models(on, agent);
        }
        self.scroll = ScrollHandle::new();
        cx.notify();
    }
}

impl Feature for Writer {
    const PLACE: Place = Place::Dialog;

    fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle(), picker: WriterPicker::default(), scroll: ScrollHandle::new() }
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
        let mut lines: Vec<Line> =
            self.picker.asking().map(|asking| Line::Said(asking.to_owned())).into_iter().collect();
        lines.extend(self.picker.rows(&snapshot, &accounts(&snapshot, on)).into_iter().map(|row| match row {
            Row::Heading(heading) => Line::Heading(one_line(&heading)),
            Row::Said(said) => Line::Said(said),
            Row::Choice { choice, name, description, chosen } => Line::Choice {
                on_cursor: self.picker.on_cursor(&choice),
                name: one_line(&name),
                description: one_line(&description),
                beside: None,
                chosen,
            },
        }));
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
