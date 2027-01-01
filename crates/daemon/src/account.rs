//! The usage limits this machine hears of, held once for each subscription. A subscription can be signed in here
//! directly, as an account that threads run on, and also be one a connected proxy pools. Its limits are then told by
//! three routes: its account's program, asked outside any turn; a program as it runs a turn; and the proxy, as it is
//! read. All three are heard into the same [`Reading`], which shows wherever the subscription does, and the first is not
//! asked while the last answers.
//!
//! The two are one where the account's program and the proxy's list name the same [`Subscription`]. Who is signed in
//! can change without Lithium, as in a terminal, so each program says it again as it starts, and an account that is
//! signed in as another starts a reading of its own. What a program says of limits is heard only while the account is
//! signed in as that program is.
//!
//! All of this is held in memory alone: after a restart nothing is known until it is heard again.

use crate::accounts::{LaunchSetup, LaunchState, Through};
use crate::limits::LimitsPoller;
use crate::thread::{ListChange, ListSender};
use lithium_protocol::{Limit, LimitReading, Limits, SendId};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

/// The sign-in to a subscription, as a provider's program and a proxy both name it. It says who the user is, so it is
/// compared on this machine and goes no further: it cannot be printed or sent, and nothing gives it back. An API key or
/// a cloud provider's login is never one.
#[derive(Clone)]
pub struct Subscription {
    provider: &'static str,
    address: String,
    /// The ChatGPT workspace, where it is said. One address can hold a subscription in each of several.
    workspace: Option<String>,
}

impl Subscription {
    pub(crate) fn new(provider: &'static str, address: &str, workspace: Option<String>) -> Self {
        Self { provider, address: address.to_lowercase(), workspace }
    }

    fn is(&self, other: &Self) -> bool {
        let apart = matches!((&self.workspace, &other.workspace), (Some(one), Some(other)) if one != other);
        self.provider == other.provider && self.address == other.address && !apart
    }
}

/// Whether both say the same of who is signed in, where `None` is anyone but a named subscription.
fn alike(one: Option<&Subscription>, other: Option<&Subscription>) -> bool {
    match (one, other) {
        (Some(one), Some(other)) => one.is(other),
        (None, None) => true,
        _ => false,
    }
}

/// What has been heard of one subscription's limits. Each account and pooled account that is the subscription holds
/// the same one. Read and changed only under the lock of the [`Subscriptions`] that hold it.
#[derive(Clone)]
struct Reading(Arc<Mutex<Limits>>);

impl Reading {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(Limits::NotYetKnown)))
    }

    fn is(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    fn limits(&self) -> Limits {
        self.lock().clone()
    }

    /// `whole` where the report is of every window there is, so that one it leaves out is no more. Of two windows of
    /// one name in one report, the more used is kept: it stops the user first.
    fn hear(&self, report: Vec<Limit>, heard: u64, whole: bool) {
        let mut windows: Vec<LimitReading> = Vec::new();
        for limit in report {
            match windows.iter_mut().find(|said| said.limit.window() == limit.window()) {
                Some(said) if limit.used() > said.limit.used() => said.limit = limit,
                Some(_) => {}
                None => windows.push(LimitReading { limit, heard }),
            }
        }
        let mut limits = self.lock();
        let known = match std::mem::replace(&mut *limits, Limits::NotYetKnown) {
            Limits::Heard { windows } => windows,
            _ => Vec::new(),
        };
        let windows = match whole {
            // In the order of the report, with what has been heard since it was made.
            true => freshest(windows, known.into_iter().filter(|known| known.heard > heard)),
            false => freshest(known, windows),
        };
        *limits = Limits::Heard { windows };
    }

    /// For another reading that turns out to be of the same subscription.
    fn join(&self, other: &Self) {
        if self.is(other) {
            return;
        }
        let mut limits = self.lock();
        match (&mut *limits, other.limits()) {
            (Limits::Heard { windows }, Limits::Heard { windows: others }) => {
                *windows = freshest(std::mem::take(windows), others);
            }
            (Limits::Heard { .. }, _) => {}
            (limits, others) => *limits = others,
        }
    }

    /// What was heard before is kept, as a report that may since have changed, whose age says so.
    fn none_said(&self) {
        let mut limits = self.lock();
        if *limits == Limits::NotYetKnown {
            *limits = Limits::Unavailable;
        }
    }

    fn lock(&self) -> MutexGuard<'_, Limits> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.0.lock().expect("the limits are consistent")
    }
}

/// A provider reports a window as it stands now, so the latest heard of a window replaces all that was heard of it
/// before, whichever route it came by. Those of `known` keep their places.
fn freshest(mut known: Vec<LimitReading>, others: impl IntoIterator<Item = LimitReading>) -> Vec<LimitReading> {
    for other in others {
        match known.iter_mut().find(|known| known.limit.window() == other.limit.window()) {
            Some(known) if known.heard > other.heard => {}
            Some(known) => *known = other,
            None => known.push(other),
        }
    }
    known
}

pub(crate) fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// Shows the account's limits in one thread.
type Shows = Box<dyn Fn(&Limits) + Send>;

/// An account that threads run on.
struct Direct {
    /// What its limits are until any are heard, as [`LaunchSetup::unheard`] says them.
    unheard: Limits,
    /// Whom its programs last said they are signed in as.
    signed_in: Option<Subscription>,
    reading: Reading,
    threads: Vec<(u64, Shows)>,
    next: u64,
    launching: LaunchSetup,
}

impl Direct {
    fn new(unheard: Limits) -> Self {
        let (reading, launching) = (Reading::new(), LaunchSetup::default());
        Self { unheard, signed_in: None, reading, threads: Vec::new(), next: 0, launching }
    }

    /// Whether any are ever heard. What a program says of limits is not this account's, where nothing is.
    fn told(&self) -> bool {
        !matches!(self.unheard, Limits::NoSource { .. })
    }

    fn limits(&self) -> Limits {
        if self.told() { self.reading.limits() } else { self.unheard.clone() }
    }

    fn forget(&mut self) {
        (self.signed_in, self.reading) = (None, Reading::new());
    }

    /// Which of the pooled accounts are the account's subscription. None where a proxy, or two, tell those of one name
    /// apart, since nothing says which of them the account is.
    fn among(&self, pooled: &[Pooled]) -> Vec<usize> {
        let Some(signed_in) = &self.signed_in else { return Vec::new() };
        let named = |at: &usize| pooled[*at].subscription.as_ref().is_some_and(|pooled| pooled.is(signed_in));
        let named: Vec<usize> = (0..pooled.len()).filter(named).collect();
        let apart = |one: &Pooled, other: &Pooled| {
            one.connection == other.connection || !alike(one.subscription.as_ref(), other.subscription.as_ref())
        };
        let mut pairs =
            named.iter().enumerate().flat_map(|(at, one)| named[at + 1..].iter().map(move |other| (one, other)));
        if pairs.any(|(one, other)| apart(&pooled[*one], &pooled[*other])) { Vec::new() } else { named }
    }
}

/// An account a proxy pools, as the proxy last listed it.
struct Pooled {
    connection: String,
    id: SendId,
    subscription: Option<Subscription>,
    reading: Reading,
    /// Whether the proxy could last read its limits.
    answers: bool,
}

/// An account a proxy lists, and what reading its limits through the proxy came to.
pub(crate) struct Relayed {
    pub(crate) id: SendId,
    pub(crate) subscription: Option<Subscription>,
    /// Every window its provider gives, and when it gave them. `None` where they could not be read.
    pub(crate) windows: Option<(Vec<Limit>, u64)>,
}

#[derive(Default)]
struct State {
    /// By the name threads run on each as.
    accounts: HashMap<String, Direct>,
    pooled: Vec<Pooled>,
    list: Option<ListSender>,
}

impl State {
    fn account(&mut self, name: &str) -> &mut Direct {
        self.accounts.get_mut(name).expect("an account is held from when it is first named")
    }

    /// Called after any change to who is signed in or what a proxy lists, and the only place that decides which are
    /// one. An account no proxy lists any more keeps the reading they had, which is still its own subscription's.
    fn pair(&mut self) {
        for account in self.accounts.values_mut() {
            let among = account.among(&self.pooled);
            let Some(first) = among.first() else {
                if self.pooled.iter().any(|pooled| pooled.reading.is(&account.reading)) {
                    account.reading = Reading::new();
                }
                continue;
            };
            let reading = self.pooled[*first].reading.clone();
            for at in among {
                reading.join(&self.pooled[at].reading);
                self.pooled[at].reading = reading.clone();
            }
            reading.join(&account.reading);
            account.reading = reading;
        }
    }

    fn pooled_with<'a>(&'a self, account: &'a Direct) -> impl Iterator<Item = &'a Pooled> {
        self.pooled.iter().filter(|pooled| pooled.reading.is(&account.reading))
    }

    /// The accounts whose limits a proxy tells of, which are not asked for them.
    fn relayed(&self) -> Vec<String> {
        let relayed = |account: &Direct| self.pooled_with(account).any(|pooled| pooled.answers);
        self.accounts.iter().filter(|(_, account)| relayed(account)).map(|(name, _)| name.clone()).collect()
    }

    /// Each thread takes only what differs from what it shows.
    fn show(&self) {
        for account in self.accounts.values().filter(|account| !account.threads.is_empty()) {
            let limits = account.limits();
            for (_, shows) in &account.threads {
                shows(&limits);
            }
        }
    }

    /// The account's limits, and the pooled account it is one with.
    fn shown(&self, name: &str) -> Option<(Limits, Option<SendId>)> {
        let account = self.accounts.get(name)?;
        Some((account.limits(), self.pooled_with(account).next().map(|pooled| pooled.id)))
    }

    /// Told of only where the account then shows otherwise.
    fn change<T>(&mut self, name: &str, change: impl FnOnce(&mut Direct) -> T) -> T {
        let before = self.shown(name);
        let changed = change(self.account(name));
        self.pair();
        if self.shown(name) != before {
            self.tell();
        }
        changed
    }

    /// Perhaps not every window there is, since a program tells of some as it goes.
    fn hear(&mut self, name: &str, windows: Vec<Limit>) {
        let account = self.account(name);
        if account.told() && !windows.is_empty() {
            account.reading.hear(windows, now(), false);
            self.tell();
        }
    }

    fn tell(&self) {
        self.show();
        if let Some(list) = &self.list {
            list.send(ListChange::Accounts);
        }
    }
}

/// Every subscription this machine hears the limits of, by the accounts signed in to them here and those the machine's
/// proxies pool.
#[derive(Default)]
pub(crate) struct Subscriptions {
    state: Mutex<State>,
    /// When each account was last asked who is signed in to it, and for the limits no proxy tells.
    asking: LimitsPoller,
}

impl Subscriptions {
    pub(crate) fn telling(list: ListSender) -> Arc<Self> {
        let state = State { list: Some(list), ..State::default() };
        Arc::new(Self { state: Mutex::new(state), asking: LimitsPoller::default() })
    }

    pub(crate) fn asking(&self) -> &LimitsPoller {
        &self.asking
    }

    /// The one of the name, which is held from now on. Where it is new, its limits are `unheard` until any are heard.
    pub(crate) fn account(self: &Arc<Self>, name: &str, unheard: Limits) -> Account {
        self.lock().accounts.entry(name.to_owned()).or_insert_with(|| Direct::new(unheard));
        Account { name: name.to_owned(), held: self.clone() }
    }

    /// Nothing heard over the route before is of the one the account's programs now start over.
    pub(crate) fn reroute(&self, name: &str, unheard: Limits) {
        let mut state = self.lock();
        if let Some(account) = state.accounts.get_mut(name) {
            account.unheard = unheard;
            account.forget();
            state.tell();
        }
    }

    /// For an account whose program now starts otherwise, and so may be signed in to another account of the provider's.
    /// What was heard of a subscription a proxy pools stays with the pooled account.
    pub(crate) fn forget(&self, name: &str) {
        let mut state = self.lock();
        if state.accounts.contains_key(name) {
            state.change(name, Direct::forget);
        }
    }

    /// Its limits, and the pooled account it is one with. `None` for one never named.
    pub(crate) fn shown(&self, name: &str) -> Option<(Limits, Option<SendId>)> {
        self.lock().shown(name)
    }

    /// `None` where no reading of it has succeeded.
    pub(crate) fn pooled(&self, id: SendId) -> Option<Vec<LimitReading>> {
        let state = self.lock();
        let limits = state.pooled.iter().find(|pooled| pooled.id == id)?.reading.limits();
        if let Limits::Heard { windows } = limits { Some(windows) } else { None }
    }

    /// `listed` is what the connection's proxy now lists, in place of what it did: nothing, where it cannot be read. An
    /// account whose limits could not be read keeps what was heard of them. An account of this machine's that a proxy
    /// told of until now is asked itself, at once. The caller tells the list.
    pub(crate) fn pool(&self, connection: &str, listed: Vec<Relayed>) {
        let left: Vec<String> = {
            let mut state = self.lock();
            let relayed = state.relayed();
            let (before, others) =
                std::mem::take(&mut state.pooled).into_iter().partition(|pooled| pooled.connection == connection);
            let before: Vec<Pooled> = before;
            state.pooled = others;
            let mut said = Vec::new();
            for Relayed { id, subscription, windows } in listed {
                // An account signed in at the proxy as another since shows nothing of the one before.
                let same =
                    |pooled: &&Pooled| pooled.id == id && alike(pooled.subscription.as_ref(), subscription.as_ref());
                let reading = before.iter().find(same).map_or_else(Reading::new, |pooled| pooled.reading.clone());
                let (connection, answers) = (connection.to_owned(), windows.is_some());
                state.pooled.push(Pooled { connection, id, subscription, reading, answers });
                said.extend(windows.map(|windows| (id, windows)));
            }
            state.pair();
            for (id, (windows, heard)) in said {
                if let Some(pooled) = state.pooled.iter().find(|pooled| pooled.id == id) {
                    pooled.reading.hear(windows, heard, true);
                }
            }
            state.show();
            let still = state.relayed();
            relayed.into_iter().filter(|name| !still.contains(name)).collect()
        };
        for name in left {
            self.asking.afresh(&name, || {});
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.state.lock().expect("the subscriptions are consistent")
    }
}

/// One of the accounts that threads run on, by its name.
#[derive(Clone)]
pub(crate) struct Account {
    name: String,
    held: Arc<Subscriptions>,
}

pub(crate) struct LimitsFollower {
    account: Account,
    key: u64,
}

impl Drop for LimitsFollower {
    fn drop(&mut self) {
        let mut state = self.account.held.lock();
        let threads = &mut state.account(&self.account.name).threads;
        let gone = threads.iter().position(|(key, _)| *key == self.key).map(|at| threads.remove(at));
        drop(state);
        // It can hold the last of its thread, which is let go of outside the lock.
        drop(gone);
    }
}

impl Account {
    /// One apart from the daemon's own. `told` when the agent's provider tells of its limits.
    pub(crate) fn new(told: bool) -> Self {
        Arc::<Subscriptions>::default().account("", LaunchSetup::default().unheard(told))
    }

    pub(crate) fn removed(name: &'static str) -> Self {
        let account = Self::new(false);
        account.held.lock().account(&account.name).launching.remove(name);
        account
    }

    pub(crate) fn launched(&self, launching: LaunchSetup) {
        self.held.lock().account(&self.name).launching = launching;
    }

    pub(crate) fn launch_state(&self) -> LaunchState {
        self.held.lock().account(&self.name).launching.launch_state()
    }

    pub(crate) fn route(&self) -> Option<Arc<dyn Through>> {
        let mut state = self.held.lock();
        let launching = &state.account(&self.name).launching;
        launching.launch_state().enabled().then(|| launching.route())?
    }

    pub(crate) fn limits(&self) -> Limits {
        self.held.lock().account(&self.name).limits()
    }

    /// The thread `shows` the limits until the returned [`LimitsFollower`] is dropped.
    pub(crate) fn follow(&self, shows: impl Fn(&Limits) + Send + 'static) -> LimitsFollower {
        let mut state = self.held.lock();
        let held = state.account(&self.name);
        shows(&held.limits());
        let key = held.next;
        held.next += 1;
        held.threads.push((key, Box::new(shows)));
        LimitsFollower { account: self.clone(), key }
    }

    /// Whom the account's program says is signed in to it: `None` for anyone but a named subscription. Where that is
    /// another than before, nothing heard until now is this account's. Whether it was.
    pub(crate) fn signed_in(&self, subscription: Option<Subscription>) -> bool {
        self.held.lock().change(&self.name, |held| {
            let another = held.told() && !alike(held.signed_in.as_ref(), subscription.as_ref());
            if another {
                held.forget();
            }
            held.signed_in = subscription.filter(|_| held.told());
            another
        })
    }

    /// Whom a program started to run a thread says is signed in to it. The folder it runs in can set a sign-in of its
    /// own, so where it names another than the account is known by, the account is asked again.
    pub(crate) fn run_as(&self, subscription: Option<Subscription>) {
        if self.signed_in(subscription) {
            self.held.asking.afresh(&self.name, || {});
        }
    }

    /// Whether a proxy tells of the limits, so that the account itself need not be asked for them.
    pub(crate) fn relayed(&self) -> bool {
        self.held.lock().relayed().contains(&self.name)
    }

    /// Those of whoever is signed in to the account now.
    pub(crate) fn hear(&self, windows: Vec<Limit>) {
        self.held.lock().hear(&self.name, windows);
    }

    /// What a program that said it is signed in as `subscription` tells. One open since before another signed in is
    /// passed over: it may go on as either, and does not say which.
    pub(crate) fn hear_as(&self, subscription: Option<&Subscription>, windows: Vec<Limit>) {
        let mut state = self.held.lock();
        if alike(state.account(&self.name).signed_in.as_ref(), subscription) {
            state.hear(&self.name, windows);
        }
    }

    pub(crate) fn none_said(&self) {
        self.held.lock().change(&self.name, |held| held.reading.none_said());
    }

    #[cfg(test)]
    pub(crate) fn followers(&self) -> usize {
        self.held.lock().account(&self.name).threads.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_is_one_with_a_pooled_account_only_where_both_name_one_sign_in() {
        let ada =
            |workspace: Option<&str>| Some(Subscription::new("codex", "ada@example.com", workspace.map(str::to_owned)));
        let typed = Some(Subscription::new("codex", "Ada@Example.COM", None));
        let claude = Some(Subscription::new("claude", "ada@example.com", None));
        let cases = [
            ("one address however it is typed", typed, vec![("a", ada(None))], true),
            ("one address of two providers", claude, vec![("a", ada(None))], false),
            ("one workspace", ada(Some("1")), vec![("a", ada(Some("1"))), ("a", ada(Some("2")))], true),
            ("two workspaces", ada(Some("1")), vec![("a", ada(Some("2")))], false),
            ("a workspace only the proxy says", ada(None), vec![("a", ada(Some("1")))], true),
            ("either of two workspaces", ada(None), vec![("a", ada(Some("1"))), ("a", ada(Some("2")))], false),
            ("either of two in two proxies", ada(None), vec![("a", ada(Some("1"))), ("b", ada(Some("2")))], false),
            ("the same in two proxies", ada(None), vec![("a", ada(Some("1"))), ("b", ada(Some("1")))], true),
            ("neither names anyone", None, vec![("a", None)], false),
        ];
        for (case, signed_in, pooled, one) in cases {
            let subscriptions = Arc::<Subscriptions>::default();
            let account = subscriptions.account("codex", Limits::NotYetKnown);
            for connection in ["a", "b"] {
                let listed = pooled.iter().filter(|(of, _)| *of == connection).map(|(_, subscription)| Relayed {
                    id: SendId::new().unwrap(),
                    subscription: subscription.clone(),
                    windows: None,
                });
                subscriptions.pool(connection, listed.collect());
            }

            account.signed_in(signed_in);

            assert_eq!(subscriptions.shown("codex").unwrap().1.is_some(), one, "{case}");
        }
    }
}
