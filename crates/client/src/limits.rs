//! What a provider's usage limits and a thread's context say: each window's name, how much of it is used, when it
//! resets and how old the reading is, in the words and the [`Tone`] every app shows them in. An app draws the meters.

use crate::amounts::tokens;
use crate::data::{Account, ContextUsage, LimitReading, Limits, Models};
use crate::measure::Measure;
use crate::palette::Tone;
use std::cmp::Reverse;

const OLD_AFTER: u64 = 15 * 60;

/// Claude Code warns from here.
const NEAR: u8 = 75;

pub const NOT_YET_KNOWN: &str = "not yet known";

const NO_SOURCE: &str = "no source";

const NOT_AVAILABLE: &str = "not available";

/// Before a pool's windows in a row, which are not one account's.
const AVERAGE: &str = "average";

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

/// What a row says is asked of [`meters::text`](crate::meters::text). `averaged` where the limits are several accounts'
/// as one. `now` is seconds since the Unix epoch.
pub(crate) fn text(limits: &Limits, averaged: bool, now: u64) -> LimitsText {
    let windows = match limits {
        Limits::NoSource { .. } => return unknown(NO_SOURCE),
        Limits::NotYetKnown => return unknown(NOT_YET_KNOWN),
        Limits::Unavailable => return unknown(NOT_AVAILABLE),
        Limits::Heard { windows } => windows,
    };
    let windows: Vec<Window> = windows.iter().map(|heard| Window::of(heard, averaged, now)).collect();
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
    let aged_least = aged(least.clone(), &[most], now);
    let led = |Form(mut parts): Form| {
        if averaged {
            parts.insert(0, (format!("{AVERAGE} "), Tone::Muted));
        }
        Form(parts)
    };
    LimitsText {
        fuller: vec![
            led(aged(form(&all, Window::whole), &all, now)),
            led(aged(form(&uses, Window::used), &uses, now)),
            led(aged_least.clone()),
        ],
        kept: vec![aged_least, least],
    }
}

pub struct Gauge {
    pub name: String,
    /// Percent, and the tone of its meter; `None` where unknown or the window has reset since.
    pub used: Option<(u8, Tone)>,
    /// As "resets in 4h".
    pub reset: Option<String>,
}

impl Gauge {
    /// How much is used, in words. It is what a meter is read for, so it is in the tone of text until it nears full.
    pub fn figure(&self) -> Option<(String, Tone)> {
        let (used, tone) = self.used?;
        Some((format!("{used}%"), if tone == Tone::Muted { Tone::Foreground } else { tone }))
    }
}

/// One for each window heard of, and how old they are once that matters. `averaged` and `now` as [`text`] takes them.
pub(crate) fn gauges(limits: &Limits, averaged: bool, now: u64) -> (Vec<Gauge>, Option<String>) {
    let Limits::Heard { windows } = limits else { return (Vec::new(), None) };
    let windows: Vec<Window> = windows.iter().map(|heard| Window::of(heard, averaged, now)).collect();
    let age = age(&windows.iter().collect::<Vec<_>>(), now);
    let gauge = |window: Window| Gauge {
        used: window.used.map(|used| (used, tone(Some(used)))),
        reset: window.reset(),
        name: window.name,
    };
    (windows.into_iter().map(gauge).collect(), age)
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
    /// It is several accounts' as one. Its reset is then the soonest of theirs, when only that account's share of what
    /// is used comes back, so it is said as the first of them.
    averaged: bool,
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
    fn of(LimitReading { limit, heard }: &LimitReading, averaged: bool, now: u64) -> Self {
        let used = limit.used().map(|used| used.percent());
        let (used, resets) = match limit.resets() {
            None => (used, Reset::Unknown),
            Some(resets) if resets > now => (used, Reset::In(resets - now)),
            Some(_) => (None, Reset::Passed),
        };
        let window = limit.window();
        let long = length(window.minutes.get());
        // A family of Claude's models has the one window, a week, so its name says which window it is. Antigravity's
        // groups have several, told apart by how long each is.
        let name = match window.models {
            None => long,
            Some(Models::Opus) => "Opus".to_owned(),
            Some(Models::Sonnet) => "Sonnet".to_owned(),
            Some(Models::Fable) => "Fable".to_owned(),
            Some(Models::Gemini) => format!("{long} Gemini"),
            Some(Models::ClaudeAndGpt) => format!("{long} Claude/GPT"),
        };
        Self { name, averaged, used, resets, heard: *heard }
    }

    fn says_more_than_its_reset(&self) -> bool {
        self.used.is_some() || matches!(self.resets, Reset::Passed)
    }

    fn reset(&self) -> Option<String> {
        match self.resets {
            Reset::Unknown => None,
            Reset::In(left) => {
                let resets = if self.averaged { "first reset" } else { "resets" };
                Some(format!("{resets} in {}", duration(left)))
            }
            Reset::Passed => Some("has reset".to_owned()),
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
