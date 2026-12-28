use super::{Daemons, Machine, Section, Settings, Showing, hosts};
use gpui::{App, Context, Keystroke};
use lithium_client::client::{Client, Outcome, Ticket};
use lithium_client::data::SendId;
use lithium_client::settings::logins::{self, Provider, Request};

pub(super) struct SigningIn<'a>(Option<&'a Client>);

impl<'a> SigningIn<'a> {
    pub(super) fn new(cx: &'a App) -> Self {
        Self(Daemons::global(cx).client())
    }
}

impl Provider for SigningIn<'_> {
    type Ticket = Ticket;

    fn ask(&mut self, machine: Machine, request: Request) -> Option<Ticket> {
        let client = self.0?;
        Some(match request {
            Request::Status(agent) => client.provider_login_status(machine, agent),
            Request::Start(agent) => client.provider_login(machine, agent),
            Request::Add(change) => client.change_account(machine, change),
        })
    }

    fn input(&mut self, machine: Machine, session: SendId, bytes: Vec<u8>) {
        if let Some(client) = self.0 {
            client.provider_login_input(machine, session, bytes);
        }
    }

    fn stop(&mut self, ticket: Ticket) {
        if let Some(client) = self.0 {
            client.stop_hearing(ticket);
        }
    }
}

pub(super) fn agent(cx: &App) -> Option<(Machine, String)> {
    let chat = Showing::global(cx).chat(cx);
    let machine = chat.machine();
    let snapshot = Daemons::global(cx).snapshot();
    let agent = match chat.thread() {
        Some(at) => snapshot.thread(at)?.agent()?,
        None => snapshot.new_thread().agent?,
    };
    let offer = snapshot.offer(machine)?;
    (snapshot.up(machine) && offer.accounts.iter().any(|a| a.id == agent && logins::available(a)))
        .then_some((machine, agent))
}

impl Settings {
    pub(super) fn follow_logins(&mut self, cx: &App) {
        if self.visible && self.page.is_some_and(Section::is_accounts) && self.within.is_none() {
            self.logins.follow(&hosts(cx), &mut SigningIn::new(cx));
        }
    }

    pub(super) fn login_answer(&mut self, ticket: Ticket, outcome: &Outcome, cx: &App) {
        let response = match outcome {
            Outcome::Response(response) => Some(response),
            Outcome::Dropped | Outcome::NotSent(_) | Outcome::Ended => None,
            Outcome::Taken | Outcome::Sent(_) | Outcome::Draft(_) => return,
        };
        if !self.logins.heard(ticket, response) && self.logins.showing() {
            self.follow_logins(cx);
        }
    }

    pub(super) fn login_key(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) {
        let Some(press) = crate::keys::typed(keystroke, false) else { return };
        if press.matches("ctrl+v") || press.matches("ctrl+shift+v") || press.matches("super+v") {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                self.logins.input(text.into_bytes(), &mut SigningIn::new(cx));
            }
        } else {
            let from_chat = self.logins.from_chat();
            self.logins.key(&press, &mut SigningIn::new(cx));
            if !self.logins.showing() {
                if from_chat {
                    cx.emit(super::Ask::Close);
                } else {
                    self.follow_logins(cx);
                    self.scroll.scroll_to_item(0);
                }
            }
        }
    }
}
