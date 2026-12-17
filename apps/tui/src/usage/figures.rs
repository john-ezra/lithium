//! What every machine that answered said its threads used, added up for one stretch of time.

use jiff::{Timestamp, ToSpan, ZonedDateTime};
use lithium_client::data::{Cost, PeriodUsage, Tokens, UsageReport};
use std::collections::{BTreeMap, BTreeSet};

const DAYS: usize = 90;
const HOURS: i64 = 24;
const HOUR: i64 = 60 * 60;

/// Each runs until now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Past {
    Day,
    Week,
    /// T3 Code's default.
    #[default]
    Month,
    Quarter,
}

impl Past {
    pub const ALL: [Self; 4] = [Self::Day, Self::Week, Self::Month, Self::Quarter];

    pub fn name(self) -> &'static str {
        match self {
            Self::Day => "24h",
            Self::Week => "7d",
            Self::Month => "30d",
            Self::Quarter => "90d",
        }
    }

    /// How often its bars come, and what one covers.
    pub fn bars(self) -> (&'static str, &'static str) {
        match self {
            Self::Day => ("Hourly", "Hour"),
            Self::Week | Self::Month => ("Daily", "Day"),
            Self::Quarter => ("Weekly", "Week"),
        }
    }

    /// What its breakdown by the bar is called.
    pub fn by(self) -> &'static str {
        match self {
            Self::Day => "by hour",
            Self::Week | Self::Month => "by day",
            Self::Quarter => "by week",
        }
    }
}

/// When the bars of every stretch begin, as of one moment: one answer from a machine, divided at all of them, serves
/// every one.
pub struct Calendar {
    days: Vec<ZonedDateTime>,
    hours: Vec<ZonedDateTime>,
}

impl Calendar {
    /// In the time zone of `now`.
    pub fn new(now: &ZonedDateTime) -> Self {
        let day = |back: usize| now.checked_sub((back as i64).days()).and_then(|day| day.start_of_day()).ok();
        // The daemon counts by the hour of UTC, which a zone half an hour off it does not share.
        let hour = now.timestamp().as_second().div_euclid(HOUR);
        let hours = (0..HOURS).rev().filter_map(|back| Timestamp::from_second((hour - back) * HOUR).ok());
        Self {
            days: (0..DAYS).rev().filter_map(day).collect(),
            hours: hours.map(|at| at.to_zoned_datetime(now.time_zone().clone())).collect(),
        }
    }

    /// As [`lithium_client::daemons::Daemons::usage`] takes them.
    pub fn starts(&self) -> Vec<u64> {
        self.days.iter().chain(&self.hours).map(milliseconds).collect::<BTreeSet<u64>>().into_iter().collect()
    }

    /// The last week ends today, and the first is the day short that thirteen of them are over ninety.
    fn bars(&self, past: Past) -> Vec<&ZonedDateTime> {
        let last = |days: usize| self.days.iter().skip(self.days.len().saturating_sub(days)).collect();
        match past {
            Past::Day => self.hours.iter().collect(),
            Past::Week => last(7),
            Past::Month => last(30),
            Past::Quarter => self.days.rchunks(7).rev().filter_map(<[ZonedDateTime]>::first).collect(),
        }
    }
}

fn milliseconds(at: &ZonedDateTime) -> u64 {
    u64::try_from(at.timestamp().as_millisecond()).unwrap_or(0)
}

#[derive(Clone, Copy)]
pub struct Sum {
    pub tokens: Tokens,
    /// Of what has a price; `None` where none of it has.
    pub cost: Option<Cost>,
    /// Whether some of it has no price.
    pub unpriced: bool,
}

impl Sum {
    const NONE: Self = Self { tokens: Tokens::NONE, cost: None, unpriced: false };

    fn add(&mut self, used: &PeriodUsage) {
        self.tokens += used.tokens;
        match used.cost {
            Some(cost) => *self.cost.get_or_insert_default() += cost,
            None => self.unpriced |= used.tokens.total() > 0,
        }
    }
}

pub struct Figures<'a> {
    /// When each bar begins.
    pub bars: Vec<&'a ZonedDateTime>,
    /// With the bar each is in.
    used: Vec<(usize, &'a PeriodUsage)>,
    /// How many of each provider's threads were used, each counted once.
    threads: BTreeMap<&'a str, u64>,
}

impl<'a> Figures<'a> {
    /// `reports` answer [`Calendar::starts`].
    pub fn of(calendar: &'a Calendar, reports: impl Clone + IntoIterator<Item = &'a UsageReport>, past: Past) -> Self {
        let (starts, bars) = (calendar.starts(), calendar.bars(past));
        let bar = |period: usize| {
            let start = starts.get(period)?;
            bars.partition_point(|bar| milliseconds(bar) <= *start).checked_sub(1)
        };
        let used = reports.clone().into_iter().flat_map(|report| &report.used);
        let used = used.filter_map(|used| Some((bar(used.period)?, used))).collect();
        let mut threads = BTreeMap::new();
        for last_used in reports.into_iter().flat_map(|report| &report.threads) {
            if bar(last_used.period).is_some() {
                *threads.entry(last_used.provider.as_str()).or_default() += last_used.threads;
            }
        }
        Self { bars, used, threads }
    }

    /// `key` is told the bar.
    pub fn by<K: Ord>(&self, key: impl Fn(usize, &'a PeriodUsage) -> K) -> BTreeMap<K, Sum> {
        let mut sums = BTreeMap::new();
        for (bar, used) in &self.used {
            sums.entry(key(*bar, used)).or_insert(Sum::NONE).add(used);
        }
        sums
    }

    /// `None` where nothing was used.
    pub fn all(&self) -> Option<Sum> {
        self.by(|_, _| ()).remove(&())
    }

    pub fn threads(&self, provider: &str) -> u64 {
        self.threads.get(provider).copied().unwrap_or(0)
    }

    pub fn all_threads(&self) -> u64 {
        self.threads.values().sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;
    use jiff::tz::TimeZone;

    #[test]
    fn each_stretch_of_time_holds_what_was_used_since_its_first_day_began() {
        // Two days after New York's clocks went back.
        let zone = TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
        let now = date(2026, 11, 3).at(10, 30, 0, 0).to_zoned_datetime(zone.clone()).unwrap();
        let calendar = Calendar::new(&now);
        let starts = calendar.starts();
        let used = [
            (date(2026, 11, 3).at(10, 0, 0, 0), 1),
            (date(2026, 11, 2).at(10, 0, 0, 0), 10),
            (date(2026, 10, 28).at(0, 0, 0, 0), 100),
            (date(2026, 10, 27).at(23, 0, 0, 0), 1_000),
            (date(2026, 10, 5).at(0, 0, 0, 0), 10_000),
            (date(2026, 10, 4).at(23, 0, 0, 0), 100_000),
            (date(2026, 8, 6).at(0, 0, 0, 0), 1_000_000),
        ];
        let used = used.map(|(at, output)| {
            let at = milliseconds(&at.to_zoned_datetime(zone.clone()).unwrap());
            let period = starts.partition_point(|start| *start <= at) - 1;
            let tokens = Tokens { output, ..Tokens::NONE };
            PeriodUsage { period, provider: "codex".to_owned(), model: "gpt-6.2-sol".to_owned(), tokens, cost: None }
        });
        let reports = [UsageReport { used: used.to_vec(), ..UsageReport::default() }];
        let held = Past::ALL.map(|past| {
            let figures = Figures::of(&calendar, &reports, past);
            (figures.bars.len(), figures.all().unwrap().tokens.total())
        });
        assert_eq!(held, [(24, 1), (7, 111), (30, 11_111), (13, 1_111_111)]);
    }
}
