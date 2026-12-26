use super::Host;
use crate::machine::Machine;
use crate::response::Response;
use crate::response::agent::AgentResponse;
use lithium_protocol::{
    Account, AccountVariable, PooledAccount, PooledName, ProxyConnection, ProxyReading, SendId, SignIn,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Reveal {
    #[default]
    All,
    Logins,
}

impl Reveal {
    fn includes(self, account: &Account) -> bool {
        match self {
            // What a connection's proxy calls its accounts is asked of the connection, not of its entries.
            Self::All => account.active() && account.through.is_none(),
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
    /// What each of the machine's connections that is on was asked.
    pooled: Vec<Pooled<T>>,
}

/// What a connection's proxy calls the accounts it pools. A name is held by its account's id, which is never another
/// account's, so no account is shown under an address that is not its own, whatever was read of the proxy since.
struct Pooled<T> {
    connection: String,
    /// The accounts the connection listed when its proxy was last asked. Once it lists others, one of them unnamed,
    /// it is asked again.
    asked: Vec<SendId>,
    names: Vec<PooledName>,
    asking: Asking<T>,
}

enum Asking<T> {
    Out(T),
    Answered,
    Failed,
}

impl<T> Pooled<T> {
    fn ask(&mut self, listed: Vec<SendId>, ticket: Option<T>) {
        (self.asked, self.asking) = (listed, ticket.map_or(Asking::Failed, Asking::Out));
    }

    fn names(&self, account: SendId) -> bool {
        self.names.iter().any(|name| name.id == account)
    }
}

/// The accounts the connection's reading lists, by id.
fn listed(connection: &ProxyConnection) -> Vec<SendId> {
    match &connection.reading {
        ProxyReading::Read { accounts } => accounts.iter().map(|account| account.id).collect(),
        ProxyReading::NotYetRead | ProxyReading::Failed { .. } => Vec::new(),
    }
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
            .map(|connection| {
                let id = connection.id.clone();
                let mut pooled =
                    Pooled { connection: id.clone(), asked: Vec::new(), names: Vec::new(), asking: Asking::Failed };
                pooled.ask(listed(connection), ask(Revealed::Pooled(id)));
                pooled
            })
            .collect();
    }

    /// A lost link, a change of launch options, or a connection added, removed or switched ends the reveal. A
    /// connection whose proxy has been read since it was asked, and now lists an account it has no name for, is asked
    /// again.
    pub fn follow(&mut self, hosts: &[Host], mut ask: impl FnMut(Machine, Revealed) -> Option<T>) {
        let Some(machine) = self.shown else { return };
        let host = hosts.iter().find(|host| host.machine == machine && host.up && !host.controller);
        let pooling = pooling(self.reveal, host.map_or(&[], |host| host.proxies.as_slice()));
        if !pooling.clone().map(|connection| &connection.id).eq(self.pooled.iter().map(|pooled| &pooled.connection)) {
            return self.hide();
        }
        for (pooled, connection) in self.pooled.iter_mut().zip(pooling) {
            let listed = listed(connection);
            if listed != pooled.asked && !listed.iter().all(|account| pooled.names(*account)) {
                pooled.ask(listed, ask(machine, Revealed::Pooled(connection.id.clone())));
            }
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
        let pooled = self.pooled.iter().find(|pooled| pooled.connection == connection)?;
        Some(match (pooled.names.iter().find(|name| name.id == account.id), &pooled.asking) {
            (Some(name), _) => name.email.as_deref().unwrap_or("No address reported"),
            (None, Asking::Failed) => "Address check failed",
            // Answered before the account was listed: it is asked about as soon as it is.
            (None, Asking::Out(_) | Asking::Answered) => "Checking address…",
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
        for pooled in &mut self.pooled {
            if matches!(pooled.asking, Asking::Out(t) if t == ticket) {
                pooled.asking = match reply {
                    Some(Response::Agent(AgentResponse::PooledAccounts(names))) => {
                        pooled.names.clone_from(names);
                        Asking::Answered
                    }
                    _ => Asking::Failed,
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

/// The connections whose proxies a reveal asks: those that are on, where every account shows.
fn pooling(reveal: Reveal, proxies: &[ProxyConnection]) -> impl Iterator<Item = &ProxyConnection> + Clone {
    let all = reveal == Reveal::All;
    proxies.iter().filter(move |connection| all && connection.enabled)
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
            through: None,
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

    #[test]
    fn a_pooled_account_is_shown_no_address_but_its_own_and_is_asked_about_once_listed() {
        let pooled =
            |id| PooledAccount { id, provider: "claude".into(), number: 1, limits: Limits::NotYetKnown, failed: None };
        let host = |reading| Host {
            machine: Machine::HERE,
            name: "This machine".into(),
            controller: false,
            dormant: false,
            up: true,
            accounts: Some(Vec::new()),
            proxies: vec![ProxyConnection {
                id: "proxy".into(),
                name: "CLIProxyAPI".into(),
                enabled: true,
                address: None,
                reading,
            }],
        };
        let read = |id| host(ProxyReading::Read { accounts: vec![pooled(id)] });
        let named = |names: &[(SendId, &str)]| {
            let name = |(id, email): &(SendId, &str)| PooledName { id: *id, email: Some((*email).into()) };
            Response::Agent(AgentResponse::PooledAccounts(names.iter().map(name).collect()))
        };
        let (first, second) = (SendId::new().unwrap(), SendId::new().unwrap());
        let mut shown = SignIns::default();

        // Revealed before the proxy has been read, as after a wrong key or while the proxy is down.
        shown.toggle(Machine::HERE, Reveal::All, &[], &host(ProxyReading::NotYetRead).proxies, |_| Some(1));
        shown.heard(1, Some(&named(&[])), |_, _| None);
        let mut asked = Vec::new();
        let mut ask = |_, about| {
            asked.push(about);
            u32::try_from(asked.len() + 1).ok()
        };
        shown.follow(&[read(first)], &mut ask);
        shown.heard(2, Some(&named(&[(first, "ada@example.com")])), |_, _| None);
        assert_eq!(shown.pooled(Machine::HERE, "proxy", &pooled(first)), Some("ada@example.com"));

        // The connection comes to point at another proxy, whose first Claude account is someone else's.
        shown.follow(&[read(second)], &mut ask);
        assert_ne!(shown.pooled(Machine::HERE, "proxy", &pooled(second)), Some("ada@example.com"));
        shown.heard(3, Some(&named(&[(second, "linus@example.com")])), |_, _| None);
        assert_eq!(shown.pooled(Machine::HERE, "proxy", &pooled(second)), Some("linus@example.com"));
        assert_eq!(asked, [Revealed::Pooled("proxy".into()), Revealed::Pooled("proxy".into())]);
    }
}
