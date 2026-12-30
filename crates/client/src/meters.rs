//! What every view of usage limits shows, so that none says otherwise than another: the meter of an account, or that of
//! a pool with accounts in it after it. The details column shows the one of what its thread runs on, and of a pool's
//! accounts only the one the thread is on. The usage dialog shows every one of the machine's, each pool with all of its
//! accounts. A row says as many words of one meter as fit. No view shows a subscription twice: a thread runs on an
//! account or through a pool, and the dialog leaves an account that is also pooled to its pool.

use crate::daemons::DaemonOffer;
use crate::data::{Account, Limits, PooledAccount, ProxyConnection};
use crate::limits::{self, Gauge, LimitsText, by_provider};
use crate::models::provider_name;
use crate::pool::Pool;
use crate::proxy;

/// What limits are of: an account, or a pool.
pub struct Source {
    pub meter: Meter,
    /// Of a pool, accounts its meter is of: for a thread the one it is on, where the proxy says which, and for the
    /// machine every one. None of a pool of one, whose meter is that account's, or of an account.
    pub accounts: Vec<Meter>,
}

pub struct Meter {
    /// An account's by its provider, then its own name where that is another, or by its name in the pool. A pool's says
    /// that it is one.
    pub name: String,
    /// Beside the name, muted: that the thread is on the account, and how old the readings are once that matters.
    pub beside: Option<String>,
    /// Under the name, muted, each from a new line: what a pool is of, and why the proxy's latest reading of an account
    /// failed where what shows is from one before it.
    pub says: Vec<String>,
    pub shows: Shows,
}

pub enum Shows {
    /// At least one.
    Gauges(Vec<Gauge>),
    /// Why there are none, in a sentence.
    Nothing(String),
}

const NOT_YET_KNOWN: &str = "Not yet known.";
const NOT_AVAILABLE: &str = "The provider gives none for an API key or while signed out.";
const NONE_REPORTED: &str = "The provider reported none.";
const NO_SOURCE: &str = "The provider tells of none.";
const NONE_READ: &str = "None of its accounts could be read.";

/// Said where nothing on the machine has any.
pub const NO_LIMITS_HERE: &str = "No usage limits available on this machine.";

/// Beside the account in a pool that the thread is on.
const ON_ACCOUNT: &str = "this thread";

/// Of what runs on `agent`, a thread or an entry, and is told `limits`. `now` is seconds since the Unix epoch.
pub fn source(offer: Option<&DaemonOffer>, agent: &str, limits: &Limits, now: u64) -> Source {
    if let Some(pool) = offer.and_then(|offer| Pool::of(offer, agent, limits, now)) {
        return Source::pool(&pool, false, now);
    }
    let account = offer.and_then(|offer| offer.accounts.iter().find(|account| account.id == agent));
    Source::alone(own(account.map_or_else(|| provider_name(agent).to_owned(), name), limits, now))
}

/// As [`source`], in one row.
pub fn text(offer: Option<&DaemonOffer>, agent: &str, limits: &Limits, now: u64) -> LimitsText {
    match offer.and_then(|offer| Pool::of(offer, agent, limits, now)) {
        None => limits::text(limits, false, now),
        Some(Pool { pooled: Ok(pooled), .. }) => limits::text(&pooled.limits, pooled.averaged(), now),
        Some(Pool { pooled: Err(why), .. }) => limits::unknown(&why.brief()),
    }
}

/// Every one of the machine's: its own accounts that are on and have a source of limits, each provider's together,
/// then the pools of each connection that is on. A connection that shows none says why, once.
pub fn all(offer: &DaemonOffer, now: u64) -> Vec<Source> {
    let connections = || offer.proxies.iter().filter(|connection| connection.enabled);
    let listed = |id| {
        connections().any(|connection| {
            proxy::accounts(connection).is_ok_and(|accounts| accounts.iter().any(|pooled| pooled.id == id))
        })
    };
    let told = |account: &Account| !matches!(account.limits, Limits::NoSource { .. });
    let direct = by_provider(offer.accounts.clone())
        .into_iter()
        .filter(|account| account.active() && told(account) && !account.pooled.is_some_and(listed));
    let pools = |connection: &ProxyConnection| match proxy::accounts(connection) {
        Err(why) => vec![Source::alone(Meter::without(connection.name.clone(), why.said()))],
        Ok(accounts) => {
            let mut providers: Vec<&str> = Vec::new();
            for account in accounts {
                if !providers.contains(&account.provider.as_str()) {
                    providers.push(&account.provider);
                }
            }
            let pool = |provider| Source::pool(&Pool::whole(connection, provider, now), true, now);
            providers.into_iter().map(pool).collect()
        }
    };
    let own = direct.map(|account| Source::alone(own(name(&account), &account.limits, now)));
    own.chain(connections().flat_map(pools)).collect()
}

impl Source {
    fn alone(meter: Meter) -> Self {
        Self { meter, accounts: Vec::new() }
    }

    /// With `every` account in it, or else only the one the thread is on.
    fn pool(pool: &Pool, every: bool, now: u64) -> Self {
        let on = |what: &str| format!("{what} on {}", pool.connection());
        let pooled = match &pool.pooled {
            Ok(pooled) => pooled,
            Err(why) => return Self::alone(Meter::without(pool.name(), why.said()).under(on("Accounts"))),
        };
        let caption = |meter: Meter| if every { meter.under(on(&pooled.covers())) } else { meter };
        if let [(_, only)] = &pooled.accounts[..] {
            return Self::alone(caption(Meter::pooled(pool.name(), only, now)));
        }
        let failed = pooled.accounts.iter().any(|(_, each)| each.failed.is_some());
        let none = || if failed { NONE_READ } else { NOT_YET_KNOWN }.to_owned();
        let meter = caption(Meter::new(pool.name(), &pooled.limits, pooled.averaged(), none, now));
        let account = |(name, account): &(String, &PooledAccount)| Meter::pooled(name.clone(), account, now);
        let accounts = match pooled.on() {
            _ if every => pooled.accounts.iter().map(account).collect(),
            Some(on) => vec![account(on).noted(ON_ACCOUNT)],
            None => Vec::new(),
        };
        Self { meter, accounts }
    }
}

impl Meter {
    /// Where there are none, `none` says why.
    fn new(name: String, limits: &Limits, averaged: bool, none: impl FnOnce() -> String, now: u64) -> Self {
        let (gauges, age) = limits::gauges(limits, averaged, now);
        let shows = if gauges.is_empty() { Shows::Nothing(none()) } else { Shows::Gauges(gauges) };
        Self { name, beside: age, says: Vec::new(), shows }
    }

    /// Of one account in a pool.
    fn pooled(name: String, account: &PooledAccount, now: u64) -> Self {
        let failed = account.failed.map(proxy::pooled_failure);
        let none = || failed.clone().unwrap_or_else(|| NOT_YET_KNOWN.to_owned());
        let meter = Self::new(name, &account.limits, false, none, now);
        let outdated = failed.filter(|_| !meter.gauges().is_empty());
        Self { says: outdated.into_iter().collect(), ..meter }
    }

    fn without(name: String, why: String) -> Self {
        Self { name, beside: None, says: Vec::new(), shows: Shows::Nothing(why) }
    }

    /// With `says` first under the name.
    fn under(mut self, says: String) -> Self {
        self.says.insert(0, says);
        self
    }

    /// With `note` before what is beside the name already.
    fn noted(self, note: &str) -> Self {
        let beside = self.beside.map_or_else(|| note.to_owned(), |beside| format!("{note} · {beside}"));
        Self { beside: Some(beside), ..self }
    }

    pub fn gauges(&self) -> &[Gauge] {
        if let Shows::Gauges(gauges) = &self.shows { gauges } else { &[] }
    }
}

fn own(name: String, limits: &Limits, now: u64) -> Meter {
    let none = || {
        let why = match limits {
            Limits::NoSource { .. } => NO_SOURCE,
            Limits::NotYetKnown => NOT_YET_KNOWN,
            Limits::Unavailable => NOT_AVAILABLE,
            Limits::Heard { .. } => NONE_REPORTED,
        };
        why.to_owned()
    };
    Meter::new(name, limits, false, none, now)
}

/// Of an account of the machine's own.
fn name(account: &Account) -> String {
    let provider = provider_name(&account.provider);
    if account.name == provider { account.name.clone() } else { format!("{provider} · {}", account.name) }
}
