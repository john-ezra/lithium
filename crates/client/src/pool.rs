//! What a thread that runs through a proxy connection has left: the limits of the accounts the connection's proxy
//! pools of the thread's provider, each its own and all of them as one. The machine names the connection in the limits
//! it tells for a thread or an entry, and for a thread the account it is on where the proxy says, and nothing here
//! works out either.

use crate::daemons::DaemonOffer;
use crate::data::{LimitReading, Limits, PooledAccount, ProxyConnection, SendId};
use crate::limits::{self, LimitsText};
use crate::models::provider_name;
use crate::proxy::{self, NoAccounts};
use lithium_protocol::{Limit, UsedPercent, Window};

pub struct Pool<'a> {
    pub connection: &'a ProxyConnection,
    pub pooled: Result<Pooled<'a>, NoAccounts>,
}

/// The accounts of one provider that a proxy pools, of which there is at least one.
pub struct Pooled<'a> {
    /// Each with its name, in the order they are numbered.
    pub accounts: Vec<(String, &'a PooledAccount)>,
    /// The place in `accounts` of the one the thread is on. `None` where that is not known, and of an entry.
    on: Option<usize>,
    /// Of them all, said as one account's are.
    pub limits: Limits,
    /// How many of them have been read, and so are in `limits`.
    read: usize,
}

impl<'a> Pool<'a> {
    /// Of what runs on `agent` and is told `limits`. `None` where that is an account of the provider's own.
    pub fn of(offer: &'a DaemonOffer, agent: &str, limits: &Limits, now: u64) -> Option<Self> {
        let told = limits.pool()?;
        let connection = offer.proxies.iter().find(|connection| connection.id == told.connection)?;
        let provider = &offer.accounts.iter().find(|account| account.id == agent)?.provider;
        Some(Self { connection, pooled: Pooled::of(connection, provider, told.account, now) })
    }
}

impl<'a> Pooled<'a> {
    fn of(connection: &'a ProxyConnection, provider: &str, on: Option<SendId>, now: u64) -> Result<Self, NoAccounts> {
        let all = proxy::accounts(connection)?;
        let accounts: Vec<_> = all
            .iter()
            .filter(|account| account.provider == provider)
            .map(|account| (proxy::pooled_name(all, account), account))
            .collect();
        if accounts.is_empty() {
            return Err(NoAccounts::NoneOf(provider_name(provider).to_owned()));
        }
        let read: Vec<&[LimitReading]> = accounts.iter().filter_map(|(_, account)| windows(account)).collect();
        let on = accounts.iter().position(|(_, account)| Some(account.id) == on);
        Ok(Self { limits: together(&read, now), read: read.len(), on, accounts })
    }

    /// The account the thread is on, with its name.
    pub fn on(&self) -> Option<&(String, &'a PooledAccount)> {
        self.accounts.get(self.on?)
    }

    /// Whether its limits are of several accounts as one, and so an average, or one account's own.
    pub fn averaged(&self) -> bool {
        self.read > 1
    }

    /// How many accounts its limits cover, as "3 accounts", or "2 of 3 accounts" where one could not be read.
    pub fn covers(&self) -> String {
        let all = self.accounts.len();
        let of = if self.read < all { format!("{} of ", self.read) } else { String::new() };
        format!("{of}{all} account{}", if all == 1 { "" } else { "s" })
    }
}

/// What a row says of the limits of a thread on `agent`, or of the agent's own entry, told as `limits`: through a
/// connection, the pool's. Every row an app draws of limits asks here, so that none says otherwise than another.
pub fn text(agent: &str, limits: &Limits, offer: Option<&DaemonOffer>, now: u64) -> LimitsText {
    match offer.and_then(|offer| Pool::of(offer, agent, limits, now)) {
        None => limits::text(limits, now),
        Some(Pool { pooled: Ok(pooled), .. }) => limits::text(&pooled.limits, now),
        Some(Pool { pooled: Err(why), .. }) => limits::unknown(&why.brief()),
    }
}

/// `None` where none have been read.
fn windows(account: &PooledAccount) -> Option<&[LimitReading]> {
    match &account.limits {
        Limits::Heard { windows } if !windows.is_empty() => Some(windows),
        _ => None,
    }
}

/// In each window any of the accounts has: the average of their use, the soonest of their resets, and the oldest of
/// the readings. Every account counts alike, whatever its plan, since providers say how full an account is and not how
/// large.
fn together(accounts: &[&[LimitReading]], now: u64) -> Limits {
    if accounts.is_empty() {
        return Limits::Unavailable;
    }
    let mut windows: Vec<Window> = Vec::new();
    for reading in accounts.iter().copied().flatten() {
        if !windows.contains(&reading.limit.window()) {
            windows.push(reading.limit.window());
        }
    }
    windows.sort_by_key(|window| (window.minutes, window.models.is_some()));
    let average = |window: Window| {
        let mut said: Vec<&LimitReading> =
            accounts.iter().filter_map(|account| holding(account, window, now)).collect();
        // One that has reset since it was read no longer says how full its account is.
        if said.iter().any(|reading| stands(reading, now)) {
            said.retain(|reading| stands(reading, now));
        }
        let used: Vec<f64> =
            said.iter().filter_map(|reading| Some(f64::from(reading.limit.used()?.percent()))).collect();
        // Of no account at all it is not a number, and so not said.
        let used = UsedPercent::of_percent(used.iter().sum::<f64>() / used.len() as f64);
        let resets = said.iter().filter_map(|reading| reading.limit.resets()).min();
        let heard = said.iter().map(|reading| reading.heard).min()?;
        Some(LimitReading { limit: Limit::new(window, used, resets)?, heard })
    };
    Limits::Heard { windows: windows.into_iter().filter_map(average).collect() }
}

/// The reading that says how much of `window` the account has left, where it has that window. One it has used up stops
/// it in every other of the same use that is no longer, until that one resets: with its week used up, its five hours
/// are full too, and until the week turns.
fn holding(account: &[LimitReading], window: Window, now: u64) -> Option<&LimitReading> {
    let own = account.iter().find(|reading| reading.limit.window() == window)?;
    let used_up = |reading: &&LimitReading| {
        let of = reading.limit.window();
        stands(reading, now)
            && reading.limit.used().is_some_and(|used| used.percent() == 100)
            && of.minutes >= window.minutes
            && (of.models.is_none() || of.models == window.models)
    };
    Some(account.iter().filter(used_up).max_by_key(|reading| reading.limit.resets()).unwrap_or(own))
}

/// Whether the window has yet to reset since it was read, as far as is known.
fn stands(reading: &LimitReading, now: u64) -> bool {
    reading.limit.resets().is_none_or(|resets| resets > now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{Account, Pool as Told, PooledFailure, ProxyReading, ProxyRouting};

    const NOW: u64 = 1_800_000_000;
    const HOUR: u64 = 3600;
    const DAY: u64 = 24 * HOUR;

    fn window(minutes: u32, used: u8, resets: u64) -> LimitReading {
        let window = Window { minutes: minutes.try_into().unwrap(), models: None };
        let used = UsedPercent::try_from(used).unwrap();
        LimitReading { limit: Limit::new(window, Some(used), Some(resets)).unwrap(), heard: NOW }
    }

    /// Its five hours and its week, each as how much is used and when it resets.
    fn account(provider: &str, number: u32, said: Option<[(u8, u64); 2]>) -> PooledAccount {
        let windows = |[five, week]: [(u8, u64); 2]| Limits::Heard {
            windows: vec![window(5 * 60, five.0, five.1), window(7 * 24 * 60, week.0, week.1)],
        };
        PooledAccount {
            id: SendId::new().unwrap(),
            provider: provider.to_owned(),
            number,
            name: None,
            limits: said.map_or(Limits::Unavailable, windows),
            failed: said.is_none().then_some(PooledFailure::RateLimited),
        }
    }

    #[test]
    fn a_pool_averages_what_each_of_the_providers_accounts_can_still_serve() {
        let accounts = vec![
            account("claude", 1, Some([(40, NOW + HOUR), (44, NOW + 3 * DAY)])),
            // Its week is used up, so its five hours are full until the week turns, whatever they say.
            account("claude", 2, Some([(12, NOW + 60), (100, NOW + 2 * DAY)])),
            // Its five hours have reset since they were read, which leaves how full they are unknown and not zero.
            account("claude", 3, Some([(90, NOW - 60), (60, NOW + 5 * DAY)])),
            account("claude", 4, None),
            account("codex", 1, Some([(0, NOW + 60), (0, NOW + 60)])),
        ];
        let connection = ProxyConnection {
            id: "proxy-1".to_owned(),
            name: "Proxy".to_owned(),
            enabled: true,
            routing: ProxyRouting::Optional,
            address: None,
            reading: ProxyReading::Read { accounts },
        };
        let limits = Limits::NoSource { pool: Some(Told::of(&connection.id)) };
        let entry = Account {
            id: "claude-proxy-1".to_owned(),
            provider: "claude".to_owned(),
            name: "Proxy · Claude".to_owned(),
            enabled: true,
            isolated: false,
            preferences: Vec::new(),
            missing_programs: Vec::new(),
            arguments: None,
            through: Some(connection.id.clone()),
            pooled: None,
            limits: limits.clone(),
        };
        let offer = DaemonOffer { accounts: vec![entry], proxies: vec![connection], ..DaemonOffer::default() };

        let pooled = Pool::of(&offer, "claude-proxy-1", &limits, NOW).unwrap().pooled.ok().unwrap();

        let windows = vec![window(5 * 60, 70, NOW + HOUR), window(7 * 24 * 60, 68, NOW + 2 * DAY)];
        assert_eq!(pooled.limits, Limits::Heard { windows });
        assert_eq!(pooled.covers(), "3 of 4 accounts");
    }
}
