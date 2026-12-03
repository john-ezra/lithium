//! Times are reckoned on the daemon machine's clock and in its time zone.

use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use lithium_protocol::{SHORTEST_INTERVAL, Schedule, ScheduledTask};
use std::time::{SystemTime, UNIX_EPOCH};

const MISSED_AFTER: u64 = 10 * 60_000;

/// Milliseconds since the Unix epoch.
pub(crate) fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
}

pub(crate) fn next_run(task: &ScheduledTask, from: u64) -> Option<u64> {
    if !task.enabled {
        return None;
    }
    match &task.schedule {
        Schedule::Once { run_at } => (*run_at > from).then_some(*run_at),
        // Elapsed time, across changes of the clock for summer time too.
        Schedule::Interval { every_ms } => from.checked_add((*every_ms).max(SHORTEST_INTERVAL)),
        Schedule::FixedTime { time_of_day, weekdays } => {
            let (hour, minute) = time_of_day_of(time_of_day)?;
            let zone = TimeZone::system();
            let from_stamp = Timestamp::from_millisecond(i64::try_from(from).ok()?).ok()?;
            let today = from_stamp.to_zoned_datetime(zone.clone()).date();
            (0..=7).find_map(|days: i64| {
                let date = today.checked_add(days.days()).ok()?;
                let candidate = date.at(hour, minute, 0, 0).to_zoned_datetime(zone.clone()).ok()?;
                let at = u64::try_from(candidate.timestamp().as_millisecond()).ok()?;
                let weekday = u8::try_from(candidate.weekday().to_sunday_zero_offset()).ok()?;
                (at > from && (weekdays.is_empty() || weekdays.contains(&weekday))).then_some(at)
            })
        }
    }
}

/// A task that runs once counts from when that run began, so that a run started by hand before its time does not use it
/// up.
pub(crate) fn next_after_run(task: &ScheduledTask, now: u64) -> Option<u64> {
    let from = match task.schedule {
        Schedule::Once { .. } => task.last_run_at.unwrap_or(now),
        _ => now,
    };
    next_run(task, from)
}

pub(crate) fn missed(schedule: &Schedule, due: u64, now: u64) -> bool {
    matches!(schedule, Schedule::FixedTime { .. }) && now.saturating_sub(due) > MISSED_AFTER
}

/// So that a task changed from one to the other keeps its next run.
pub(crate) fn same(a: &Schedule, b: &Schedule) -> bool {
    match (a, b) {
        (
            Schedule::FixedTime { time_of_day: a, weekdays: on_a },
            Schedule::FixedTime { time_of_day: b, weekdays: on_b },
        ) => {
            let days = |weekdays: &[u8]| {
                let mut days = weekdays.to_vec();
                days.sort_unstable();
                days.dedup();
                if days.len() == 7 { Vec::new() } else { days }
            };
            time_of_day_of(a).is_some() && time_of_day_of(a) == time_of_day_of(b) && days(on_a) == days(on_b)
        }
        _ => a == b,
    }
}

/// `HH:MM` or `H:MM`.
pub(crate) fn time_of_day_of(text: &str) -> Option<(i8, i8)> {
    let (hour, minute) = text.trim().split_once(':')?;
    let digits = |part: &str, most: i8, lengths: &[usize]| {
        let number = part.parse::<i8>().ok()?;
        (lengths.contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_digit()) && number <= most)
            .then_some(number)
    };
    Some((digits(hour, 23, &[1, 2])?, digits(minute, 59, &[2])?))
}

/// `at` is in milliseconds since the Unix epoch, and is written in UTC.
pub(crate) fn iso(at: u64) -> String {
    let at = i64::try_from(at).ok().and_then(|at| Timestamp::from_millisecond(at).ok());
    at.map_or_else(String::new, |at| at.to_string())
}

/// `text` must carry its offset from UTC. The result is in milliseconds since the Unix epoch.
pub(crate) fn from_iso(text: &str) -> Option<u64> {
    u64::try_from(text.trim().parse::<Timestamp>().ok()?.as_millisecond()).ok()
}

pub(crate) fn zone_name() -> String {
    TimeZone::system().iana_name().unwrap_or("UTC").to_owned()
}
