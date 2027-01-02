//! Sign-ins belong to one account on one machine. A name groups the rows, never their credentials or status.

use super::pages::choice;
use super::{Choice, Fit, Host, Line, Section};
use crate::data::{Account, AccountChange, LoginScreen, LoginStatus, SendId, SignIn};
use crate::keys::{Hint, KeyCode, Modifiers, Press};
use crate::machine::Machine;
use crate::models::provider_name;
use crate::response::Response;
use crate::response::agent::AgentResponse;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Refresh,
    Start(usize),
    Browser,
}

impl Action {
    pub(super) fn verb(self) -> &'static str {
        match self {
            Self::Refresh => "refresh",
            Self::Start(_) => "sign in",
            Self::Browser => "open",
        }
    }
}

pub enum Request {
    Status(String),
    Start(String),
    Add(AccountChange),
}

pub trait Provider {
    type Ticket: Copy + Eq;

    fn ask(&mut self, machine: Machine, request: Request) -> Option<Self::Ticket>;
    fn input(&mut self, machine: Machine, session: SendId, bytes: Vec<u8>);
    fn stop(&mut self, ticket: Self::Ticket);
}

/// The default CLI home includes any argument-only presets.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Group {
    provider: String,
    name: Option<String>,
}

impl Group {
    fn of(account: &Account) -> Self {
        Self { provider: account.provider.clone(), name: account.isolated.then(|| account.name.clone()) }
    }

    fn title(&self) -> String {
        let provider = provider_name(&self.provider);
        match &self.name {
            Some(name) => format!("{provider} / “{name}”"),
            None => format!("{provider} / Default"),
        }
    }

    fn matches(&self, account: &Account) -> bool {
        self.provider == account.provider
            && match &self.name {
                Some(name) => account.isolated && account.name.to_lowercase() == name.to_lowercase(),
                None => account.is_first(),
            }
    }
}

/// A row keeps its action across reordering, but never across replacement of the account it refers to.
#[derive(Clone, PartialEq, Eq)]
struct Target {
    group: Group,
    machine: Machine,
    agent: Option<String>,
}

struct Row<T> {
    id: usize,
    target: Target,
    check: Option<T>,
    status: Option<LoginStatus>,
}

struct Dialog<T> {
    target: Target,
    host: String,
    browser_failed: bool,
    from_chat: bool,
    state: State<T>,
}

enum State<T> {
    /// The reply and the updated offer may arrive in either order.
    Adding(Option<T>),
    Running(T, Option<LoginScreen>),
    Finished(String),
}

pub struct Logins<T> {
    machine: Option<Machine>,
    rows: Vec<Row<T>>,
    next_id: usize,
    dialog: Option<Dialog<T>>,
}

impl<T> Default for Logins<T> {
    fn default() -> Self {
        Self { machine: None, rows: Vec::new(), next_id: 0, dialog: None }
    }
}

/// Whether the account has a sign-in of the provider's. An entry that runs through a proxy connection has none.
pub fn available(account: &Account) -> bool {
    matches!(account.provider.as_str(), "claude" | "codex") && account.active() && account.through.is_none()
}

fn groups(hosts: &[Host]) -> impl Iterator<Item = Group> {
    let mut groups = BTreeMap::new();
    for account in hosts.iter().filter(|host| !host.runs_no_work).flat_map(|host| host.accounts.iter().flatten()) {
        let signs_in = account.through.is_none() && (account.enabled || account.isolated);
        if matches!(account.provider.as_str(), "claude" | "codex") && signs_in {
            let group = Group::of(account);
            let key = (group.provider.clone(), group.name.as_ref().map(|name| name.to_lowercase()));
            groups.entry(key).or_insert(group);
        }
    }
    groups.into_values()
}

// Labels are shared by the group. Sign-in checks are confined to the selected machine.
fn selected(hosts: &[Host], machine: Option<Machine>) -> impl Iterator<Item = &Host> {
    hosts.iter().filter(move |host| !host.runs_no_work && machine.is_none_or(|m| host.machine == m))
}

fn target(group: &Group, host: &Host) -> Result<Target, &'static str> {
    if host.dormant {
        return Err("Not connected");
    }
    let accounts = host.accounts.as_ref().ok_or(if host.up { "Connecting…" } else { "Offline" })?;
    let first = accounts.iter().find(|a| a.id == group.provider).ok_or("Unavailable")?;
    if !first.enabled {
        return Err("Disabled");
    }
    if !first.missing_programs.is_empty() {
        return Err("Not installed");
    }
    let account = accounts.iter().find(|a| group.matches(a));
    if account.is_none()
        && let Some(name) = &group.name
        && accounts.iter().any(|a| a.provider == group.provider && a.name.to_lowercase() == name.to_lowercase())
    {
        return Err("Name in use by a preset");
    }
    Ok(Target { group: group.clone(), machine: host.machine, agent: account.map(|a| a.id.clone()) })
}

const UNREACHED: &str = "Could not reach this machine. Reconnect and try again.";

impl<T: Copy + Eq> Logins<T> {
    pub fn set_machine(&mut self, machine: Option<Machine>) {
        if self.machine != machine {
            self.rows.clear();
            self.machine = machine;
        }
    }

    pub fn showing(&self) -> bool {
        self.dialog.is_some()
    }

    pub fn from_chat(&self) -> bool {
        self.dialog.as_ref().is_some_and(|dialog| dialog.from_chat)
    }

    pub fn close(&mut self, cx: &mut impl Provider<Ticket = T>) {
        if let Some(Dialog { state: State::Running(ticket, _), .. }) = self.dialog.take() {
            cx.stop(ticket);
        }
        self.rows.clear();
    }

    /// While Accounts is open, check a home only on first seeing it or when asked to refresh.
    pub fn follow(&mut self, hosts: &[Host], cx: &mut impl Provider<Ticket = T>) {
        if let Some(dialog) = &mut self.dialog {
            dialog.follow(hosts, cx);
            return;
        }
        let mut previous = std::mem::take(&mut self.rows);
        for group in groups(hosts) {
            for host in selected(hosts, self.machine) {
                let Ok(target) = target(&group, host) else { continue };
                if let Some(at) = previous.iter().position(|row| row.target == target) {
                    self.rows.push(previous.swap_remove(at));
                    continue;
                }
                self.next_id += 1;
                let check =
                    target.agent.as_ref().and_then(|agent| cx.ask(host.machine, Request::Status(agent.clone())));
                self.rows.push(Row { id: self.next_id, target, check, status: None });
            }
        }
    }

    pub fn act(&mut self, action: Action, hosts: &[Host], cx: &mut impl Provider<Ticket = T>) {
        if action == Action::Browser {
            self.open_link();
            return;
        }
        if self.showing() {
            return;
        }
        if action == Action::Refresh {
            self.rows.clear();
        }
        self.follow(hosts, cx);
        if let Action::Start(id) = action
            && let Some(row) = self.rows.iter().find(|row| row.id == id)
            && let Some(host) = hosts.iter().find(|host| host.machine == row.target.machine)
        {
            let target = row.target.clone();
            self.dialog = Some(Dialog {
                host: host.name.clone(),
                browser_failed: false,
                from_chat: false,
                state: start(&target, cx),
                target,
            });
        }
    }

    pub fn sign_in(
        &mut self,
        host: &Host,
        agent: &str,
        cx: &mut impl Provider<Ticket = T>,
    ) -> Result<(), &'static str> {
        let account = host.accounts.iter().flatten().find(|a| a.id == agent && available(a)).ok_or(UNREACHED)?;
        let target = Target { machine: host.machine, group: Group::of(account), agent: Some(agent.to_owned()) };
        self.dialog = Some(Dialog {
            host: host.name.clone(),
            browser_failed: false,
            from_chat: true,
            state: start(&target, cx),
            target,
        });
        Ok(())
    }

    /// True when the same ticket has another screen to come.
    pub fn heard(&mut self, ticket: T, answer: Option<&Response>) -> bool {
        if let Some(row) = self.rows.iter_mut().find(|row| row.check == Some(ticket)) {
            row.check = None;
            if let Some(Response::Agent(AgentResponse::LoginStatus(status))) = answer {
                row.status = Some(status.clone());
            }
            return false;
        }
        let Some(dialog) = &mut self.dialog else { return false };
        let adding = match &dialog.state {
            State::Adding(Some(t)) if *t == ticket => true,
            State::Running(t, _) if *t == ticket => false,
            _ => return false,
        };
        dialog.state = match answer {
            Some(Response::Agent(AgentResponse::AccountChanged)) if adding => State::Adding(None),
            Some(Response::Agent(AgentResponse::LoginScreen(screen))) if !adding => {
                dialog.state = State::Running(ticket, Some(screen.clone()));
                return true;
            }
            Some(Response::Agent(AgentResponse::LoginComplete(status))) => State::Finished(label(status)),
            Some(Response::Refused(reason)) => State::Finished(reason.clone()),
            _ => State::Finished(UNREACHED.into()),
        };
        false
    }

    pub fn hints(&self) -> Option<Vec<Hint>> {
        let dialog = self.dialog.as_ref()?;
        let mut hints = Vec::new();
        if self.link().is_some() {
            hints.push(Hint::control("ctrl+o", "open link"));
        }
        let done = matches!(dialog.state, State::Finished(_));
        hints.push(Hint::control("esc", if done { "back" } else { "cancel" }));
        Some(hints)
    }

    fn link(&self) -> Option<&str> {
        let State::Running(_, Some(screen)) = &self.dialog.as_ref()?.state else { return None };
        screen.link.as_deref().filter(|link| link.starts_with("https://"))
    }

    fn open_link(&mut self) {
        if let Some(result) = self.link().map(crate::opener::browse)
            && let Some(dialog) = &mut self.dialog
        {
            dialog.browser_failed = result.is_err();
        }
    }

    pub fn input(&self, bytes: Vec<u8>, cx: &mut impl Provider<Ticket = T>) {
        if let Some(Dialog { target, state: State::Running(_, Some(screen)), .. }) = &self.dialog {
            cx.input(target.machine, screen.session, bytes);
        }
    }

    pub fn key(&mut self, press: &Press, cx: &mut impl Provider<Ticket = T>) {
        if press.matches("escape") {
            self.close(cx);
        } else if press.matches("ctrl+o") {
            self.open_link();
        } else if let Some(bytes) = encoded(press) {
            self.input(bytes, cx);
        }
    }

    pub fn lines<A: From<Choice>>(&self, hosts: &[Host], sign_ins: &super::SignIns<T>, fit: &dyn Fit) -> Vec<Line<A>> {
        let mut lines = Vec::new();
        if let Some(dialog) = &self.dialog {
            let title = format!("{} · {}", dialog.target.group.title(), dialog.host);
            lines.push(Line::Heading(fit.one_line(&title)));
            if dialog.target.group.name.is_none() && dialog.target.agent.as_ref() != Some(&dialog.target.group.provider)
            {
                lines.extend(
                    fit.wrapped("This preset shares the provider’s default sign-in.").into_iter().map(Line::Said),
                );
            }
            match &dialog.state {
                State::Adding(_) => lines.push(Line::Said("Adding this account…".into())),
                State::Running(_, None) => lines.push(Line::Said("Starting sign-in…".into())),
                State::Running(_, Some(screen)) => {
                    if self.link().is_some() {
                        lines.push(choice(
                            Choice::Login(Action::Browser),
                            "Open sign-in link",
                            "On this device",
                            false,
                        ));
                    }
                    if dialog.browser_failed {
                        lines.extend(
                            fit.wrapped("Could not open the browser. Use the link below.").into_iter().map(Line::Said),
                        );
                    }
                    lines.extend(screen.text.lines().flat_map(|line| fit.pre_wrapped(line)).map(Line::Said));
                }
                State::Finished(result) => lines.extend(fit.wrapped(result).into_iter().map(Line::Said)),
            }
            return lines;
        }
        self.status_lines(hosts, Some(sign_ins), fit, &mut lines);
        self.actions(hosts, Some(sign_ins), fit, lines)
    }

    pub fn overview<A: From<Choice>>(&self, hosts: &[Host], fit: &dyn Fit) -> Vec<Line<A>> {
        let mut lines = Vec::new();
        self.status_lines(hosts, None, fit, &mut lines);
        self.actions(hosts, None, fit, lines)
    }

    fn status_lines<A: From<Choice>>(
        &self,
        hosts: &[Host],
        sign_ins: Option<&super::SignIns<T>>,
        fit: &dyn Fit,
        lines: &mut Vec<Line<A>>,
    ) {
        for group in groups(hosts) {
            if sign_ins.is_none() {
                lines.push(Line::Heading(fit.one_line(&group.title())));
            }
            for host in selected(hosts, self.machine) {
                let name = if sign_ins.is_some() { fit.one_line(&group.title()) } else { fit.one_line(&host.name) };
                let target = match target(&group, host) {
                    Ok(target) => target,
                    Err(reason) => {
                        lines.push(Line::Status { name, said: reason.into() });
                        continue;
                    }
                };
                let Some(row) = self.rows.iter().find(|row| row.target == target) else {
                    lines.push(Line::Status { name, said: "Checking…".into() });
                    continue;
                };
                let status = if target.agent.is_none() {
                    "Not added".to_owned()
                } else if row.check.is_some() {
                    "Checking…".to_owned()
                } else {
                    row.status.as_ref().map_or_else(|| "Check failed".into(), label)
                };
                let Some(sign_ins) = sign_ins else {
                    lines.push(Line::Status { name, said: status });
                    continue;
                };
                let said = if target.agent.is_none() {
                    "Add and connect".to_owned()
                } else {
                    let action = match row.status.as_ref().map(|s| &s.sign_in) {
                        Some(SignIn::SignedOut) => "Connect",
                        None => "Sign in",
                        _ => "Reconnect",
                    };
                    format!("{status} · {action}")
                };
                lines.push(choice(Choice::Login(Action::Start(row.id)), &name, said, false));
                if let Some(agent) = &target.agent
                    && let Some(address) = sign_ins.address(host.machine, agent)
                {
                    lines.extend(fit.wrapped(&fit.one_line(address)).into_iter().map(Line::Said));
                }
            }
        }
    }

    fn actions<A: From<Choice>>(
        &self,
        hosts: &[Host],
        sign_ins: Option<&super::SignIns<T>>,
        fit: &dyn Fit,
        mut lines: Vec<Line<A>>,
    ) -> Vec<Line<A>> {
        if lines.is_empty() {
            lines.extend(
                fit.wrapped("Enable Claude or Codex in Providers to check sign-ins.").into_iter().map(Line::Said),
            );
        }
        lines.push(Line::Heading("Manage accounts".into()));
        lines.push(choice(Choice::Login(Action::Refresh), "Refresh sign-ins", "", false));
        for host in selected(hosts, self.machine) {
            let name = fit.one_line(&host.name);
            let Some(sign_ins) = sign_ins else {
                let link = if host.dormant {
                    "Connect"
                } else if host.up {
                    "Open accounts"
                } else {
                    "Offline"
                };
                lines.push(choice(Choice::On(host.machine, Section::Accounts), &name, link, false));
                continue;
            };
            if let Some(accounts) = &host.accounts {
                lines.push(choice(Choice::Accounts(host.machine), "Add or edit accounts", &name, false));
                if accounts.iter().any(available) {
                    let action = if sign_ins.showing(host.machine) { "Hide addresses" } else { "Show addresses" };
                    lines.push(choice(Choice::ShowAccounts(host.machine, super::Reveal::Logins), action, name, false));
                }
            } else if host.dormant {
                lines.push(choice(Choice::Connect(host.machine), "Load accounts", name, false));
            } else {
                let said = if host.up { "Connecting…" } else { "Offline" };
                lines.push(Line::Status { name, said: said.into() });
            }
        }
        lines
    }
}

impl<T: Copy + Eq> Dialog<T> {
    fn follow(&mut self, hosts: &[Host], cx: &mut impl Provider<Ticket = T>) {
        if matches!(self.state, State::Finished(_)) {
            return;
        }
        let host = hosts.iter().find(|host| host.machine == self.target.machine && !host.runs_no_work && host.up);
        let Some(accounts) = host.and_then(|host| host.accounts.as_ref()) else {
            if let State::Running(ticket, _) = self.state {
                cx.stop(ticket);
            }
            self.state = State::Finished(UNREACHED.into());
            return;
        };
        if let State::Adding(None) = self.state
            && let Some(account) = accounts.iter().find(|a| available(a) && self.target.group.matches(a))
        {
            self.target.agent = Some(account.id.clone());
            self.state = start(&self.target, cx);
        }
        if let State::Running(ticket, _) = self.state
            && !accounts.iter().any(|a| Some(&a.id) == self.target.agent.as_ref() && available(a))
        {
            cx.stop(ticket);
            self.state = State::Finished("This account is no longer available.".into());
        }
    }
}

fn start<T>(target: &Target, cx: &mut impl Provider<Ticket = T>) -> State<T> {
    let pending = if let Some(agent) = &target.agent {
        cx.ask(target.machine, Request::Start(agent.clone())).map(|ticket| State::Running(ticket, None))
    } else {
        let change = AccountChange::AddProfile {
            provider: target.group.provider.clone(),
            name: target.group.name.clone().expect("only a named account can be added"),
        };
        cx.ask(target.machine, Request::Add(change)).map(|ticket| State::Adding(Some(ticket)))
    };
    pending.unwrap_or_else(|| State::Finished(UNREACHED.into()))
}

fn label(status: &LoginStatus) -> String {
    match &status.sign_in {
        SignIn::SignedIn | SignIn::Email(_) => {
            const DAY: i64 = 24 * 60 * 60;
            if let Some(expires) = status.expires_at {
                let left = expires.saturating_sub(jiff::Timestamp::now().as_second());
                if left <= 0 {
                    return "Sign-in may have expired".into();
                }
                if left <= DAY {
                    return "Signed in · Expires within a day".into();
                }
                if left <= 7 * DAY {
                    return format!("Signed in · Expires within {} days", (left + DAY - 1) / DAY);
                }
            }
            "Signed in"
        }
        SignIn::Unavailable => "Check failed",
        other => super::sign_ins::label(other),
    }
    .into()
}

fn encoded(press: &Press) -> Option<Vec<u8>> {
    let text = match press.code {
        KeyCode::Char(c) if press.modifiers == Modifiers::CTRL && c.is_ascii_alphabetic() => {
            return Some(vec![c as u8 & 0x1f]);
        }
        KeyCode::Char(c) if press.modifiers == Modifiers::NONE || press.modifiers == Modifiers::SHIFT => {
            return Some(c.to_string().into_bytes());
        }
        KeyCode::Enter | KeyCode::LineFeed => "\r",
        KeyCode::Tab => "\t",
        KeyCode::Backspace => "\x7f",
        KeyCode::Up => "\x1b[A",
        KeyCode::Down => "\x1b[B",
        KeyCode::Right => "\x1b[C",
        KeyCode::Left => "\x1b[D",
        KeyCode::Home => "\x1b[H",
        KeyCode::End => "\x1b[F",
        KeyCode::Delete => "\x1b[3~",
        _ => return None,
    };
    Some(text.as_bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{Linked, Machines};

    #[derive(Default)]
    struct Link {
        ticket: usize,
        sent: Vec<(Machine, SendId)>,
        asked: Vec<Machine>,
    }

    impl Provider for Link {
        type Ticket = usize;

        fn ask(&mut self, machine: Machine, _: Request) -> Option<usize> {
            self.asked.push(machine);
            self.ticket += 1;
            Some(self.ticket)
        }

        fn input(&mut self, machine: Machine, session: SendId, _: Vec<u8>) {
            self.sent.push((machine, session));
        }

        fn stop(&mut self, _: usize) {}
    }

    fn host(machine: Machine) -> Host {
        Host {
            machine,
            name: String::new(),
            runs_no_work: false,
            dormant: false,
            up: true,
            accounts: Some(vec![Account {
                id: "claude".into(),
                provider: "claude".into(),
                enabled: true,
                isolated: false,
                preferences: vec![],
                missing_programs: vec![],
                name: "Claude".into(),
                arguments: None,
                through: None,
                pooled: None,
                limits: crate::data::Limits::NotYetKnown,
            }]),
            proxies: Vec::new(),
        }
    }

    #[test]
    fn opening_accounts_on_one_machine_checks_sign_ins_only_there() {
        let other = Machines::new(vec![Linked::full("Workshop")]).named("Workshop").unwrap();
        let mut link = Link::default();
        let mut page = Logins::default();
        page.set_machine(Some(other));
        page.follow(&[host(Machine::HERE), host(other)], &mut link);

        assert_eq!(link.asked, [other]);
    }

    #[test]
    fn a_late_screen_from_a_cancelled_sign_in_cannot_receive_the_next_accounts_input() {
        let other = Machines::new(vec![Linked::full("Workshop")]).named("Workshop").unwrap();
        let screen = |session| {
            Response::Agent(AgentResponse::LoginScreen(LoginScreen { session, text: String::new(), link: None }))
        };
        let mut link = Link::default();
        let mut page = Logins::default();
        page.sign_in(&host(Machine::HERE), "claude", &mut link).unwrap();
        let cancelled = link.ticket;
        page.close(&mut link);
        page.sign_in(&host(other), "claude", &mut link).unwrap();
        let current = SendId::new().unwrap();
        page.heard(link.ticket, Some(&screen(current)));
        page.heard(cancelled, Some(&screen(SendId::new().unwrap())));
        page.input(b"example".to_vec(), &mut link);

        assert_eq!(link.sent, [(other, current)]);
    }
}
