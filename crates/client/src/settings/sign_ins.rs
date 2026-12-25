use super::Host;
use crate::machine::Machine;
use crate::response::Response;
use crate::response::agent::AgentResponse;
use lithium_protocol::{Account, AccountVariable, PooledAccount, PooledName, ProxyConnection, SignIn};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Reveal {
    #[default]
    All,
    Logins,
}

impl Reveal {
    fn includes(self, account: &Account) -> bool {
        match self {
            Self::All => account.active(),
            Self::Logins => super::logins::available(account) && (account.isolated || account.is_first()),
        }
    }
}

/// What a reveal asks the machine: who an account of its own is signed in as, or what a connection's proxy calls the
/// accounts it pools.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Revealed {
    /// By the account's id.
    SignIn(String),
    /// By the connection's id.
    Pooled(String),
}

/// Only the open page holds addresses. A late answer must still belong to the same reveal, even on the same machine.
pub struct SignIns<T> {
    shown: Option<Machine>,
    reveal: Reveal,
    checks: Vec<Check<T>>,
    /// What each of the machine's connections that is on was asked, by its id.
    pooled: Vec<(String, Pooled<T>)>,
}

enum Pooled<T> {
    Checking(T),
    Named(Vec<PooledName>),
    Failed,
}

struct Check<T> {
    agent: String,
    arguments: Option<String>,
    variables: Vec<AccountVariable>,
    state: State<T>,
}

enum State<T> {
    AfterRefresh(T),
    Checking(T),
    Said(String),
    Email(String),
}

impl<T> Default for SignIns<T> {
    fn default() -> Self {
        Self { shown: None, reveal: Reveal::All, checks: Vec::new(), pooled: Vec::new() }
    }
}

impl<T> SignIns<T> {
    pub fn hide(&mut self) {
        *self = Self::default();
    }

    pub fn showing(&self, machine: Machine) -> bool {
        self.shown == Some(machine)
    }

    pub fn disconnected(&mut self, machine: Machine) {
        if self.showing(machine) {
            self.hide();
        }
    }

    pub fn toggle(
        &mut self,
        machine: Machine,
        reveal: Reveal,
        accounts: &[Account],
        proxies: &[ProxyConnection],
        mut ask: impl FnMut(Revealed) -> Option<T>,
    ) {
        if self.showing(machine) {
            self.hide();
            return;
        }
        self.shown = Some(machine);
        self.reveal = reveal;
        self.checks = accounts
            .iter()
            .filter(|account| self.reveal.includes(account))
            .map(|account| Check {
                agent: account.id.clone(),
                arguments: account.arguments.clone(),
                variables: account.variables.clone(),
                state: checking(ask(Revealed::SignIn(account.id.clone()))),
            })
            .collect();
        self.pooled = pooling(reveal, proxies)
            .map(|id| (id.to_owned(), ask(Revealed::Pooled(id.to_owned())).map_or(Pooled::Failed, Pooled::Checking)))
            .collect();
    }

    /// A lost link, a change of launch options, or a connection added, removed or switched ends the reveal.
    pub fn follow(&mut self, hosts: &[Host]) {
        let Some(machine) = self.shown else { return };
        let host = hosts.iter().find(|host| host.machine == machine && host.up && !host.controller);
        let pooling = pooling(self.reveal, host.map_or(&[], |host| host.proxies.as_slice()));
        if !pooling.eq(self.pooled.iter().map(|(id, _)| id.as_str())) {
            return self.hide();
        }
        let active = host
            .and_then(|host| host.accounts.as_ref())
            .into_iter()
            .flatten()
            .filter(|account| self.reveal.includes(account));
        if !active
            .map(|account| (&account.id, &account.arguments, &account.variables))
            .eq(self.checks.iter().map(|check| (&check.agent, &check.arguments, &check.variables)))
        {
            self.hide();
        }
    }

    pub(super) fn address(&self, machine: Machine, agent: &str) -> Option<&str> {
        if !self.showing(machine) {
            return None;
        }
        let check = self.checks.iter().find(|check| check.agent == agent)?;
        Some(match &check.state {
            State::Email(address) => address,
            State::AfterRefresh(_) | State::Checking(_) => "Checking address…",
            State::Said(reason) if reason == label(&SignIn::Unavailable) => "Address check failed",
            State::Said(_) => "No address reported",
        })
    }

    /// What the connection's proxy calls the account, or how the asking stands. `None` while nothing is revealed.
    pub(super) fn pooled(&self, machine: Machine, connection: &str, account: &PooledAccount) -> Option<&str> {
        if !self.showing(machine) {
            return None;
        }
        let (_, asked) = self.pooled.iter().find(|(id, _)| id == connection)?;
        Some(match asked {
            Pooled::Checking(_) => "Checking address…",
            Pooled::Failed => "Address check failed",
            // A reading since the names were asked may list an account they do not name.
            Pooled::Named(names) => names
                .iter()
                .find(|name| name.provider == account.provider && name.number == account.number)
                .and_then(|name| name.email.as_deref())
                .unwrap_or("No address reported"),
        })
    }

    pub fn label(&self, machine: Machine, agent: &str) -> Option<&str> {
        if !self.showing(machine) {
            return None;
        }
        let check = self.checks.iter().find(|check| check.agent == agent)?;
        Some(match &check.state {
            State::AfterRefresh(_) | State::Checking(_) => "Checking…",
            State::Said(label) | State::Email(label) => label,
        })
    }
}

impl<T: Copy + Eq> SignIns<T> {
    pub fn refreshing(&mut self, machine: Machine, ticket: T) {
        if self.showing(machine) {
            for check in &mut self.checks {
                check.state = State::AfterRefresh(ticket);
            }
        }
    }

    pub fn heard(&mut self, ticket: T, reply: Option<&Response>, mut ask: impl FnMut(Machine, Revealed) -> Option<T>) {
        let Some(machine) = self.shown else { return };
        for (_, asked) in &mut self.pooled {
            if matches!(asked, Pooled::Checking(t) if *t == ticket) {
                *asked = match reply {
                    Some(Response::Agent(AgentResponse::PooledAccounts(names))) => Pooled::Named(names.clone()),
                    _ => Pooled::Failed,
                };
            }
        }
        for check in &mut self.checks {
            match check.state {
                State::AfterRefresh(t) if t == ticket && reply.is_some() => {
                    check.state = checking(ask(machine, Revealed::SignIn(check.agent.clone())));
                }
                State::Checking(t) | State::AfterRefresh(t) if t == ticket => {
                    check.state = match reply {
                        Some(Response::Agent(AgentResponse::SignIn(SignIn::Email(email)))) => {
                            State::Email(email.clone())
                        }
                        Some(Response::Agent(AgentResponse::SignIn(status))) => State::Said(label(status).into()),
                        Some(Response::Refused(reason)) => State::Said(reason.clone()),
                        _ => State::Said(label(&SignIn::Unavailable).into()),
                    };
                }
                _ => {}
            }
        }
    }
}

/// The connections whose proxies a reveal asks, by id: those that are on, where every account shows.
fn pooling(reveal: Reveal, proxies: &[ProxyConnection]) -> impl Iterator<Item = &str> + Clone {
    let all = reveal == Reveal::All;
    proxies.iter().filter(move |connection| all && connection.enabled).map(|connection| connection.id.as_str())
}

fn checking<T>(ticket: Option<T>) -> State<T> {
    ticket.map_or_else(|| State::Said(label(&SignIn::Unavailable).into()), State::Checking)
}

pub(super) fn label(status: &SignIn) -> &str {
    match status {
        SignIn::Email(address) => address,
        SignIn::SignedIn => "Signed in",
        SignIn::SignedOut => "Signed out",
        SignIn::ApiKey => "API key",
        SignIn::AmazonBedrock => "Amazon Bedrock",
        SignIn::GoogleCloud => "Google Cloud",
        SignIn::CloudProvider => "Cloud provider",
        SignIn::NotRequired => "No sign-in required",
        SignIn::Unavailable => "Account unavailable",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{Linked, Machines};
    use lithium_protocol::Limits;

    #[test]
    fn a_late_reply_cannot_replace_another_machines_account_for_the_same_provider() {
        let other = Machines::new(vec![Linked::both("Workshop")]).named("Workshop").unwrap();
        let accounts = [Account {
            id: "codex".into(),
            provider: "codex".into(),
            name: "Codex".into(),
            enabled: true,
            isolated: false,
            preferences: Vec::new(),
            missing_programs: vec![],
            arguments: None,
            variables: Vec::new(),
            limits: Limits::NotYetKnown,
        }];
        let mut shown = SignIns::default();
        shown.toggle(Machine::HERE, Reveal::All, &accounts, &[], |_| Some(1));
        shown.toggle(other, Reveal::All, &accounts, &[], |_| Some(2));
        let signed_in = |email: &str| Response::Agent(AgentResponse::SignIn(SignIn::Email(email.into())));
        shown.heard(1, Some(&signed_in("local@example.com")), |_, _| None);
        shown.heard(2, Some(&signed_in("remote@example.com")), |_, _| None);
        assert_eq!(
            (shown.label(Machine::HERE, "codex"), shown.label(other, "codex")),
            (None, Some("remote@example.com"))
        );
    }
}
