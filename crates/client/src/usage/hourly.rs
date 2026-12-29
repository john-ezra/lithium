//! What the group used by the hour, as `lithium usage` prints it: the figures the dialog adds up, undivided by any
//! calendar, for a program that keeps its own.

use super::figures::Sum;
use crate::data::{Cost, Tokens, UsageReport};
use crate::link::Link;
use crate::response::usage::GroupUsage;
use lithium_protocol::request;
use serde::Serialize;
use std::collections::BTreeMap;
use std::io;
use std::ops::RangeInclusive;
use std::path::Path;

/// In seconds, as every time here is.
const HOUR: u64 = 60 * 60;

/// Other programs read this as JSON, so a field keeps its name and its meaning once it is here.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Hourly {
    /// When the first hour covered began, since the Unix epoch. Every hour from it until now is covered.
    pub since: u64,
    /// In order of the hour, the provider and the model. An hour nothing was used in has none.
    pub used: Vec<HourUsage>,
    /// Each other machine of the group whose figures are in `used`, as this machine's daemon last had them from it.
    pub cached: Vec<Cached>,
    /// Each other machine of the group that `used` leaves out, as this machine's daemon holds none of its figures.
    pub missing: Vec<String>,
}

/// What one model used in one hour, on every machine counted.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct HourUsage {
    /// When the hour of UTC began, since the Unix epoch.
    pub hour: u64,
    pub provider: String,
    pub model: String,
    pub tokens: Tokens,
    /// Of what has a price. Left out where none of it has, which is not to have cost nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Cached {
    pub machine: String,
    /// When its figures were last confirmed, since the Unix epoch.
    pub confirmed: u64,
}

impl Hourly {
    /// Asks the daemon at `path`, which answers for its own threads and with what it holds of the group's other
    /// machines, none of which is asked. Covers every hour that began at or after `since`, as of `now`, both in seconds
    /// since the Unix epoch.
    pub async fn since(path: &Path, since: u64, now: u64) -> io::Result<Self> {
        let hours = hours(since, now);
        // The daemon counts by the hour, so a period asked for at each is that hour alone.
        let starts = hours.clone().map(|hour| hour * HOUR * 1000).collect();
        let report = Link::connect(path).await?.call(request::Usage { starts }).await?;
        Ok(Self::of(hours, report))
    }

    /// `report` answers a period for each of `hours`, which are counted from the Unix epoch.
    fn of(hours: RangeInclusive<u64>, report: UsageReport) -> Self {
        let mut group = GroupUsage::default();
        group.received(None, report);
        let mut sums: BTreeMap<(u64, &str, &str), Sum> = BTreeMap::new();
        for used in group.reports().flat_map(|report| &report.used) {
            if let Some(hour) = hours.clone().nth(used.period) {
                sums.entry((hour * HOUR, &used.provider, &used.model)).or_insert(Sum::NONE).add(used);
            }
        }
        let said = |((hour, provider, model), sum): ((u64, &str, &str), Sum)| HourUsage {
            hour,
            provider: provider.to_owned(),
            model: model.to_owned(),
            tokens: sum.tokens,
            cost: sum.cost,
        };
        let cached = |(machine, at): (&str, u64)| Cached { machine: machine.to_owned(), confirmed: at / 1000 };
        Self {
            since: hours.start().saturating_mul(HOUR),
            used: sums.into_iter().map(said).collect(),
            cached: group.cached().map(cached).collect(),
            missing: group.missing().filter_map(|(machine, _)| machine.map(str::to_owned)).collect(),
        }
    }
}

/// Each hour that began at or after `since` and by `now`, counted from the Unix epoch.
fn hours(since: u64, now: u64) -> RangeInclusive<u64> {
    since.div_ceil(HOUR)..=now / HOUR
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::PeriodUsage;
    use lithium_protocol::CachedUsage;

    #[test]
    fn each_hour_holds_what_every_machine_used_in_it_once_and_no_cost_where_nothing_has_a_price() {
        let used = |period, model: &str, output, cost: Option<u64>| PeriodUsage {
            period,
            provider: "antigravity".to_owned(),
            model: model.to_owned(),
            tokens: Tokens { output, ..Tokens::NONE },
            cost: cost.map(|output| Cost { output, ..Cost::default() }),
        };
        let cached = |machine: &str, confirmed, used| CachedUsage {
            machine: machine.to_owned(),
            confirmed,
            used,
            threads: Vec::new(),
        };
        let report = UsageReport {
            used: vec![used(0, "gemini-4-neon", 1, Some(10)), used(1, "gemini-9", 100, None)],
            cached: vec![
                cached("desk", Some(7_000), vec![used(0, "gemini-4-neon", 1_000, Some(10_000))]),
                cached("attic", None, Vec::new()),
            ],
            ..UsageReport::default()
        };

        // Half past the hour, so the first hour covered is the next to begin.
        let hourly = Hourly::of(hours(10 * HOUR + HOUR / 2, 12 * HOUR + 5), report);

        let row = |hour, model: &str, output, cost: Option<u64>| HourUsage {
            hour,
            provider: "antigravity".to_owned(),
            model: model.to_owned(),
            tokens: Tokens { output, ..Tokens::NONE },
            cost: cost.map(|output| Cost { output, ..Cost::default() }),
        };
        let expected = Hourly {
            since: 11 * HOUR,
            used: vec![row(11 * HOUR, "gemini-4-neon", 1_001, Some(10_010)), row(12 * HOUR, "gemini-9", 100, None)],
            cached: vec![Cached { machine: "desk".to_owned(), confirmed: 7 }],
            missing: vec!["attic".to_owned()],
        };
        assert_eq!(hourly, expected);
        let unpriced = serde_json::to_value(&hourly.used[1]).unwrap();
        assert_eq!(unpriced.get("cost"), None);
    }
}
