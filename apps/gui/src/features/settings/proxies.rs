//! A machine's proxy connections: connecting a proxy, and renaming, moving, switching off or removing a
//! connection. Its rows, what each asks and what each changes are the client library's
//! ([`lithium_client::settings::proxies`]); this draws them and asks the machine's daemon. Each connection's row says
//! what the machine found at its proxy as its daemon's offer tells it, so one just connected goes from being checked
//! to what was found as the offer changes.
//!
//! A management key is the secret this page asks for, typed as [`Typing`] takes one, and told to the machine once.

use super::machine_page::{DROPPED, Keyed, MachinePage, Prompt, Typing, UNREACHED};
use super::{Act, Line, Mark, Settings, switched};
use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::Confirmation;
use crate::keys::Hint;
use crate::look::{self, LINE, Look, UNIT};
use crate::parts::Lit;
use gpui::{App, Context, Div, FocusHandle, Keystroke, ParentElement, Styled, Window, div};
use lithium_client::client::{Outcome, Ticket};
use lithium_client::data::{ProxyChange, ProxyConnection, ProxyRouting};
use lithium_client::machine::Machine;
use lithium_client::proxy::found;
use lithium_client::response::Response;
use lithium_client::settings::Choice;
use lithium_client::settings::proxies::{self, Action, ProxyAsk};
use std::cell::RefCell;

/// The index of the connection's id on this page, unchanged by another connection being removed.
pub type Row = proxies::Row<usize>;

pub struct Proxies {
    machine: Machine,
    ids: RefCell<Vec<String>>,
    /// What is asked, and of which connection by its id, which is empty for a new one.
    asking: Option<(ProxyAsk, String)>,
    typing: Typing,
    /// The changes asked, by ticket.
    changing: Vec<Ticket>,
    said: Option<String>,
    /// The removal asked to be confirmed.
    removing: Option<ProxyChange>,
}

/// The machine's connections, as its daemon last listed them.
fn connections(machine: Machine, cx: &App) -> Vec<ProxyConnection> {
    Daemons::global(cx).snapshot().offer(machine).map(|offer| offer.proxies).unwrap_or_default()
}

/// The row marked, where it is one of this page's.
fn row_of(marked: Option<Act>) -> Option<Row> {
    match marked {
        Some(Act::Proxy(row)) => Some(row),
        _ => None,
    }
}

fn routing(at: usize, name: String, mode: ProxyRouting) -> Line {
    let options = proxies::MODES
        .into_iter()
        .map(|mode| (Mark::Act(Act::Proxy(Row::Mode(at, mode))), proxies::label(mode).to_owned()))
        .collect();
    let in_force = proxies::MODES.iter().position(|value| *value == mode);
    let source = (mode != ProxyRouting::Optional).then(|| proxies::TO_DISABLE.to_owned());
    Line::Select { name, options, in_force, source, placeholder: "Mixed" }
}

impl Proxies {
    fn index(&self, id: &str) -> usize {
        let mut ids = self.ids.borrow_mut();
        ids.iter().position(|held| held == id).unwrap_or_else(|| {
            ids.push(id.to_owned());
            ids.len() - 1
        })
    }

    fn own<'a>(&self, row: Row, connections: &'a [ProxyConnection]) -> Option<&'a ProxyConnection> {
        let ids = self.ids.borrow();
        let id = ids.get(*row.connection()?)?;
        connections.iter().find(|c| c.id == *id)
    }

    pub fn new(machine: Machine, window: &mut Window, cx: &mut App) -> Self {
        Self {
            machine,
            ids: RefCell::default(),
            asking: None,
            typing: Typing::new(window, cx),
            changing: Vec::new(),
            said: None,
            removing: None,
        }
    }

    /// Asks it, with the answer as it stands typed in the field.
    fn ask(&mut self, asking: ProxyAsk, connection: String, typed: String, window: &mut Window, cx: &mut App) {
        self.asking = Some((asking, connection));
        self.typing.start(typed, window, cx);
    }

    fn change(&mut self, change: ProxyChange, cx: &App) {
        let daemons = Daemons::global(cx);
        match daemons.client().filter(|_| daemons.reaches(self.machine)) {
            Some(client) => self.changing.push(client.change_proxy(self.machine, change)),
            None => self.said = Some(UNREACHED.to_owned()),
        }
    }
}

impl MachinePage for Proxies {
    fn opened_by(&self) -> Choice {
        Choice::Proxies(self.machine)
    }

    fn title(&self) -> &'static str {
        "Proxies"
    }

    fn lines(&self, cx: &App) -> Vec<Line> {
        let connections = connections(self.machine, cx);
        let choice = |proxies::Line { row, name, said, .. }| Line::Choice {
            mark: Mark::Act(Act::Proxy(row)),
            name,
            said,
            chosen: false,
        };
        let apart = || Line::Said(String::new());
        let mut lines = vec![choice(proxies::connect())];
        for connection in &connections {
            let at = self.index(&connection.id);
            lines.push(apart());
            lines.extend(proxies::lines(connection, at).into_iter().map(|line| match line.row {
                Row::Routing(_) => routing(at, line.name, connection.routing),
                _ => choice(line),
            }));
        }
        if connections.is_empty() {
            lines.extend([apart(), Line::Said(proxies::NONE_YET.to_owned())]);
        }
        lines
    }

    /// A connection's own row has a switch that says whether the connection is on, as a provider's has, with what
    /// failed at its proxy under it, and its fields are set in under it.
    fn row(&self, act: Act, name: &str, said: &str, on: Lit, _: &Window, cx: &Context<Settings>) -> (Div, Vec<Div>) {
        let valued = |in_force| dialog::valued(on, in_force, look::one_line(name), look::one_line(said), cx);
        match act {
            Act::Proxy(row @ Row::Connection(_)) => {
                let connections = connections(self.machine, cx);
                let Some(connection) = self.own(row, &connections) else { return (valued(false), Vec::new()) };
                let error = Look::global(cx).colors.error;
                let failed = found(connection)
                    .failed
                    .into_iter()
                    .map(|why| div().pl(UNIT * 5.).line_height(LINE).text_color(error).child(look::one_line(&why)));
                (switched(valued(false), connection.enabled, cx), failed.collect())
            }
            Act::Proxy(row) if row.field() => (valued(false).pl(UNIT * 5.), Vec::new()),
            _ => (valued(false), Vec::new()),
        }
    }

    fn opens_menu(&self, act: Act, cx: &App) -> Option<Act> {
        let Act::Proxy(row @ Row::Connection(at)) = act else { return None };
        let connections = connections(self.machine, cx);
        let mode = row.routing(self.own(row, &connections)?)?;
        Some(Act::Proxy(Row::Mode(at, mode)))
    }

    fn chose(&mut self, act: Act, window: &mut Window, cx: &mut App) {
        let Act::Proxy(row) = act else { return };
        let connections = connections(self.machine, cx);
        match proxies::choose(&row, self.own(row, &connections), &connections) {
            Some(Action::Ask(ask, connection, typed)) => self.ask(ask, connection, typed, window, cx),
            Some(Action::Change(change)) => self.change(change, cx),
            None => {}
        }
    }

    /// `d` on a connection's own row removes it, as confirmed.
    fn key(
        &mut self,
        keystroke: &Keystroke,
        marked: Option<Act>,
        window: &mut Window,
        cx: &mut App,
    ) -> (bool, Option<Confirmation>) {
        if let Some((asking, connection)) = self.asking.take() {
            match self.typing.key(keystroke, asking.masked(), cx) {
                Keyed::LetGo => {}
                Keyed::Given(typed) => match asking.answer(connection.clone(), typed) {
                    Ok(Some(Action::Change(change))) => self.change(change, cx),
                    Ok(Some(Action::Ask(next, connection, typed))) => self.ask(next, connection, typed, window, cx),
                    Ok(None) => {}
                    Err(why) => (self.said, self.asking) = (Some(why), Some((asking, connection))),
                },
                Keyed::Masked(issue) => {
                    (self.said, self.asking) = (issue.map(str::to_owned), Some((asking, connection)));
                }
                Keyed::Field => {
                    self.asking = Some((asking, connection));
                    return (false, None);
                }
            }
            return (true, None);
        }
        let Some(row) = row_of(marked).filter(|_| keystroke.key == "d" && !keystroke.modifiers.modified()) else {
            return (false, None);
        };
        let connections = connections(self.machine, cx);
        let Some((change, question)) = self.own(row, &connections).and_then(|connection| row.removal(connection))
        else {
            return (false, None);
        };
        self.removing = Some(change);
        (true, Some(Confirmation::new(question, "", ["Keep", "Remove"])))
    }

    fn hints(&self, marked: Option<Act>, cx: &App) -> Vec<Hint> {
        if let Some((ask, _)) = &self.asking {
            let blank = self.typing.is_blank(ask.masked(), cx);
            return vec![Hint::own("enter", ask.submit(blank)), Hint::own("esc", "cancel")];
        }
        let Some(row) = row_of(marked).filter(|row| !matches!(row, Row::Mode(..))) else { return Vec::new() };
        row.hints(self.own(row, &connections(self.machine, cx)))
    }

    fn asks(&self) -> bool {
        self.asking.is_some()
    }

    fn prompt(&self, cx: &App) -> Option<Prompt<'_>> {
        let (asking, id) = self.asking.as_ref()?;
        let connections = connections(self.machine, cx);
        let of = connections.iter().find(|connection| connection.id == *id).map_or("", |held| held.name.as_str());
        Some(Prompt {
            question: look::one_line(&asking.question(of)),
            typed: self.typing.shown(asking.masked()),
            about: Some(asking.about()),
        })
    }

    fn field_focus(&self, cx: &App) -> Option<FocusHandle> {
        let (asking, _) = self.asking.as_ref()?;
        (!asking.masked()).then(|| self.typing.focus(cx))
    }

    fn has_input(&self, cx: &App) -> bool {
        self.asking.is_some() && self.typing.has_input(cx)
    }

    fn take_said(&mut self) -> Option<String> {
        self.said.take()
    }

    fn forget_asked(&mut self) {
        self.removing = None;
    }

    fn confirmed(&mut self, cx: &App) {
        if let Some(change) = self.removing.take() {
            self.change(change, cx);
        }
    }

    /// A change the daemon refused is said in the daemon's own words, which are a sentence of what would not do.
    fn answered(&mut self, ticket: Ticket, outcome: &Outcome) -> Option<String> {
        let at = self.changing.iter().position(|asked| *asked == ticket)?;
        self.changing.remove(at);
        match outcome {
            Outcome::Response(Response::Refused(why)) => Some(look::one_line(why)),
            Outcome::Dropped | Outcome::NotSent(_) => Some(DROPPED.to_owned()),
            _ => None,
        }
    }
}
