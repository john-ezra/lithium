//! What a provider's usage limits and a thread's context say: each window's name, how much of it is used, when it
//! resets and how old the reading is, in the words and the [`Tone`] every app shows them in. An app draws the meters.

use crate::amounts::tokens;
use crate::data::{Account, ContextUsage, LimitReading, Limits, Models, ProxyConnection};
use crate::measure::Measure;
use crate::models::provider_name;
use crate::palette::Tone;
use crate::proxy;
use std::cmp::Reverse;

const OLD_AFTER: u64 = 15 * 60;

/// Claude Code warns from here.
const NEAR: u8 = 75;

pub const NOT_YET_KNOWN: &str = "not yet known";

const NO_SOURCE: &str = "no source";

pub(crate) const NOT_AVAILABLE: &str = "not available";

/// Each list runs fullest first, each form saying no more than the one before it.
pub struct LimitsText {
    /// Give way before the model and the mode do.
    pub fuller: Vec<Form>,
    /// Kept after the model and the mode have given way. The age stays with the number while it matters, since a number
    /// without its age would seem to hold now.
    pub kept: Vec<Form>,
}

/// Words, each part in its tone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Form(pub Vec<(String, Tone)>);

impl Form {
    /// The room it takes, as `measure` measures it.
    pub fn width(&self, measure: &impl Measure) -> usize {
        self.0.iter().map(|(text, _)| measure.width(text)).sum()
    }
}

impl LimitsText {
    /// The fullest form that fits in `room`. The forms are tried in one order at every width, so a narrower row never
    /// shows what a wider one did not.
    pub fn fitting(&self, room: usize, measure: &impl Measure) -> Option<&Form> {
        self.fuller.iter().chain(&self.kept).find(|form| form.width(measure) <= room)
    }

    /// Beside `name`, which keeps its whole width first: the fullest form that fits in what is left of `room`, the room
    /// the row has for the two after whatever it puts between them. None where the name leaves too little.
    pub fn beside(&self, name: &str, room: usize, measure: &impl Measure) -> Option<&Form> {
        let left = room.checked_sub(measure.width(name))?;
        self.fitting(left, measure)
    }
}

/// Where there are none to say, `why`.
pub(crate) fn unknown(why: &str) -> LimitsText {
    LimitsText { fuller: vec![Form(vec![(format!("limits: {why}"), Tone::Muted)])], kept: Vec::new() }
}

/// Of one account, whichever it is: what a row says is asked of [`pool::text`](crate::pool::text). `now` is seconds
/// since the Unix epoch.
pub(crate) fn text(limits: &Limits, now: u64) -> LimitsText {
    let windows = match limits {
        Limits::NoSource { .. } => return unknown(NO_SOURCE),
        Limits::NotYetKnown => return unknown(NOT_YET_KNOWN),
        Limits::Unavailable => return unknown(NOT_AVAILABLE),
        Limits::Heard { windows } => windows,
    };
    let windows: Vec<Window> = windows.iter().map(|heard| Window::of(heard, now)).collect();
    // `Reverse` puts a window whose use is unknown after every other.
    let Some(most) = windows.iter().min_by_key(|window| Reverse(window.used)) else {
        return LimitsText { fuller: Vec::new(), kept: Vec::new() };
    };
    let all: Vec<&Window> = windows.iter().collect();
    let mut uses: Vec<&Window> = windows.iter().filter(|window| window.says_more_than_its_reset()).collect();
    if uses.is_empty() {
        uses.push(most);
    }
    let least = form(&[most], Window::used);
    LimitsText {
        fuller: vec![aged(form(&all, Window::whole), &all, now), aged(form(&uses, Window::used), &uses, now)],
        kept: vec![aged(least.clone(), &[most], now), least],
    }
}

pub struct Gauge {
    pub name: String,
    /// Percent; `None` where unknown or the window has reset since.
    pub used: Option<(u8, Tone)>,
    pub reset: Option<String>,
}

pub enum LimitGauges {
    Unknown(&'static str),
    Heard { windows: Vec<Gauge>, age: Option<String> },
}

/// `now` is seconds since the Unix epoch.
pub fn gauges(limits: &Limits, now: u64) -> LimitGauges {
    gauges_resetting(limits, now, Window::reset)
}

/// As [`gauges`], of what several accounts have as one. A window's reset is then the soonest of theirs, when only that
/// account's share of what is used comes back, so it is said as the first of them.
pub fn averaged_gauges(limits: &Limits, now: u64) -> LimitGauges {
    gauges_resetting(limits, now, Window::first_reset)
}

fn gauges_resetting(limits: &Limits, now: u64, reset: fn(&Window) -> Option<String>) -> LimitGauges {
    let windows = match limits {
        Limits::NoSource { .. } => return LimitGauges::Unknown(NO_SOURCE),
        Limits::NotYetKnown => return LimitGauges::Unknown(NOT_YET_KNOWN),
        Limits::Unavailable => return LimitGauges::Unknown(NOT_AVAILABLE),
        Limits::Heard { windows } => windows,
    };
    let windows: Vec<Window> = windows.iter().map(|heard| Window::of(heard, now)).collect();
    let age = age(&windows.iter().collect::<Vec<_>>(), now);
    let gauge = |window: Window| Gauge {
        used: window.used.map(|used| (used, tone(Some(used)))),
        reset: reset(&window),
        name: window.name,
    };
    LimitGauges::Heard { windows: windows.into_iter().map(gauge).collect(), age }
}

/// What a meter `width` units long fills of a window `percent` used, rounded, with any use at all showing.
pub fn filled(width: usize, percent: u8) -> usize {
    let used = (width * usize::from(percent.min(100)) + 50) / 100;
    used.max(usize::from(percent > 0)).min(width)
}

pub struct Fill {
    pub used: String,
    /// The window's size, the percent used, and its tone; `None` where the provider gives no size.
    pub of: Option<(String, u8, Tone)>,
}

pub fn fill(ContextUsage { used, size }: ContextUsage) -> Fill {
    let of = size.filter(|size| *size > 0).map(|size| {
        let full = (used as f64 / size as f64 * 100.0).round().min(100.0) as u8;
        let tone = match full {
            90.. => Tone::Error,
            80.. => Tone::Warning,
            _ => Tone::Muted,
        };
        (tokens(size), full, tone)
    });
    Fill { used: tokens(used), of }
}

/// The context goes in front of the fullest form, so it gives way first.
pub fn with_context(mut said: LimitsText, context: Option<ContextUsage>) -> LimitsText {
    let Some(context) = context else { return said };
    let (words, tone) = match fill(context) {
        Fill { used, of: Some((size, _, tone)) } => (format!("context {used} / {size}"), tone),
        Fill { used, of: None } => (format!("context {used}"), Tone::Muted),
    };
    let mut parts = vec![(words, tone)];
    if let Some(Form(fullest)) = said.fuller.first().or(said.kept.first()) {
        parts.push((" · ".to_owned(), Tone::Muted));
        parts.extend(fullest.iter().cloned());
    }
    said.fuller.insert(0, Form(parts));
    said
}

/// The limits of one provider's account, as the usage dialog shows each: an account of the machine's own, or one a
/// proxy pools.
pub struct AccountLimits {
    /// The provider, the account where it is not the provider's own, and how old the readings are once that matters.
    /// An account a proxy pools is named after its connection.
    pub heading: String,
    /// Why the proxy's latest reading failed, where what shows is not from that one.
    pub note: Option<String>,
    pub shows: AccountShows,
}

pub enum AccountShows {
    Gauges(Vec<Gauge>),
    /// Why there are none, in a sentence.
    Said(String),
}

const LIMITS_NOT_YET_KNOWN: &str = "Not yet known. They show once the provider has said them.";
const LIMITS_NOT_AVAILABLE: &str = "Not available. The provider gives none for an API key, which no plan's limits \
                                    apply to, or while it is not signed in.";
const NONE_REPORTED: &str = "The provider reported none.";
/// Said where no account on the machine follows its limits.
pub const NO_LIMITS_HERE: &str = "No usage limits available on this machine.";

/// Of every account that is on and has a source of limits, each provider's together, its first account first, and
/// then of every account the machine's proxy connections that are on pool, each connection's together. An account that
/// is one with a pooled account is left to its connection, so that a subscription shows once.
/// `now` is seconds since the Unix epoch.
pub fn of_accounts(accounts: Vec<Account>, proxies: &[ProxyConnection], now: u64) -> Vec<AccountLimits> {
    let lists = |connection: &ProxyConnection, id| {
        proxy::accounts(connection).is_ok_and(|accounts| accounts.iter().any(|pooled| pooled.id == id))
    };
    let by_proxy = |account: &Account| account.pooled.is_some_and(|id| proxies.iter().any(|proxy| lists(proxy, id)));
    let told = |account: &Account| !matches!(account.limits, Limits::NoSource { .. });
    let follows = |account: &Account| account.active() && told(account) && !by_proxy(account);
    let shown = by_provider(accounts).into_iter().filter(follows);
    let own = shown.map(|account| {
        let (shows, age) = match gauges(&account.limits, now) {
            LimitGauges::Heard { windows, age } if !windows.is_empty() => (AccountShows::Gauges(windows), age),
            LimitGauges::Heard { .. } => (AccountShows::Said(NONE_REPORTED.into()), None),
            LimitGauges::Unknown(_) if account.limits == Limits::NotYetKnown => {
                (AccountShows::Said(LIMITS_NOT_YET_KNOWN.into()), None)
            }
            LimitGauges::Unknown(_) => (AccountShows::Said(LIMITS_NOT_AVAILABLE.into()), None),
        };
        let provider = provider_name(&account.provider);
        let mut heading = provider.to_owned();
        if account.name != provider {
            heading.push_str(&format!(" · {}", account.name));
        }
        if let Some(age) = age {
            heading.push_str(&format!(" · {age}"));
        }
        AccountLimits { heading, note: None, shows }
    });
    own.chain(proxies.iter().filter(|connection| connection.enabled).flat_map(|connection| pooled(connection, now)))
        .collect()
}

/// A proxy that failed, or is yet to be read, shows once, with why it shows no account.
fn pooled(connection: &ProxyConnection, now: u64) -> Vec<AccountLimits> {
    let accounts = match proxy::accounts(connection) {
        Ok(accounts) => accounts,
        Err(why) => {
            let (heading, shows) = (connection.name.clone(), AccountShows::Said(why.said()));
            return vec![AccountLimits { heading, note: None, shows }];
        }
    };
    let shown = accounts.iter().map(|account| {
        let failed = account.failed.map(proxy::pooled_failure);
        let (shows, age, note) = match gauges(&account.limits, now) {
            LimitGauges::Heard { windows, age } if !windows.is_empty() => (AccountShows::Gauges(windows), age, failed),
            LimitGauges::Heard { .. } => {
                (AccountShows::Said(failed.unwrap_or_else(|| NONE_REPORTED.into())), None, None)
            }
            LimitGauges::Unknown(_) => {
                (AccountShows::Said(failed.unwrap_or_else(|| LIMITS_NOT_YET_KNOWN.into())), None, None)
            }
        };
        let mut heading = format!("{} · {}", connection.name, proxy::pooled_title(accounts, account));
        if let Some(age) = age {
            heading.push_str(&format!(" · {age}"));
        }
        AccountLimits { heading, note, shows }
    });
    shown.collect()
}

/// Each provider's together, its first account first, so that a view heads each provider once.
pub fn by_provider(mut accounts: Vec<Account>) -> Vec<Account> {
    let mut providers: Vec<String> = Vec::new();
    for account in &accounts {
        if !providers.contains(&account.provider) {
            providers.push(account.provider.clone());
        }
    }
    accounts.sort_by_key(|account| (providers.iter().position(|kind| *kind == account.provider), !account.is_first()));
    accounts
}

fn form(windows: &[&Window], said: fn(&Window) -> String) -> Form {
    let mut parts = Vec::new();
    for window in windows {
        if !parts.is_empty() {
            parts.push((" · ".to_owned(), Tone::Muted));
        }
        parts.push((said(window), tone(window.used)));
    }
    Form(parts)
}

fn tone(used: Option<u8>) -> Tone {
    match used {
        Some(100..) => Tone::Error,
        Some(used) if used >= NEAR => Tone::Warning,
        _ => Tone::Muted,
    }
}

fn age(windows: &[&Window], now: u64) -> Option<String> {
    let oldest = windows.iter().map(|window| window.heard).min().unwrap_or(now);
    let age = now.saturating_sub(oldest);
    (age >= OLD_AFTER).then(|| format!("{} ago", duration(age)))
}

fn aged(Form(mut parts): Form, windows: &[&Window], now: u64) -> Form {
    parts.extend(age(windows, now).map(|age| (format!(" ({age})"), Tone::Muted)));
    Form(parts)
}

struct Window {
    name: String,
    /// Percent; `None` where the provider did not say or the window has reset since.
    used: Option<u8>,
    resets: Reset,
    heard: u64,
}

enum Reset {
    Unknown,
    In(u64),
    Passed,
}

impl Window {
    fn of(LimitReading { limit, heard }: &LimitReading, now: u64) -> Self {
        let used = limit.used().map(|used| used.percent());
        let (used, resets) = match limit.resets() {
            None => (used, Reset::Unknown),
            Some(resets) if resets > now => (used, Reset::In(resets - now)),
            Some(_) => (None, Reset::Passed),
        };
        let window = limit.window();
        let models = match window.models {
            None => "",
            Some(Models::Opus) => " Opus",
            Some(Models::Sonnet) => " Sonnet",
            Some(Models::Fable) => " Fable",
            Some(Models::Gemini) => " Gemini",
            Some(Models::ClaudeAndGpt) => " Claude/GPT",
        };
        Self { name: format!("{}{models}", length(window.minutes.get())), used, resets, heard: *heard }
    }

    fn says_more_than_its_reset(&self) -> bool {
        self.used.is_some() || matches!(self.resets, Reset::Passed)
    }

    fn reset(&self) -> Option<String> {
        match self.resets {
            Reset::Unknown => None,
            Reset::In(left) => Some(format!("resets in {}", duration(left))),
            Reset::Passed => Some("has reset".to_owned()),
        }
    }

    fn first_reset(&self) -> Option<String> {
        match self.resets {
            Reset::In(left) => Some(format!("first reset in {}", duration(left))),
            Reset::Unknown | Reset::Passed => self.reset(),
        }
    }

    fn whole(&self) -> String {
        match (self.used, self.reset()) {
            (Some(used), Some(reset)) => format!("{} {used}%, {reset}", self.name),
            _ => self.used(),
        }
    }

    fn used(&self) -> String {
        match (self.used, self.reset()) {
            (Some(used), _) => format!("{} {used}%", self.name),
            (None, Some(reset)) => format!("{} {reset}", self.name),
            (None, None) => self.name.clone(),
        }
    }
}

fn length(minutes: u32) -> String {
    match minutes {
        minutes if minutes % (24 * 60) == 0 => format!("{}d", minutes / (24 * 60)),
        minutes if minutes % 60 == 0 => format!("{}h", minutes / 60),
        minutes => format!("{minutes}m"),
    }
}

/// As "3d", "5h" or "12m", rounded down, and never under a minute.
pub fn duration(seconds: u64) -> String {
    match (seconds / 86_400, seconds / 3600, seconds / 60) {
        (days, ..) if days >= 2 => format!("{days}d"),
        (_, hours, _) if hours >= 2 => format!("{hours}h"),
        (.., minutes) => format!("{}m", minutes.max(1)),
    }
}
