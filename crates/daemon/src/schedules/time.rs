//! When a scheduled task runs next, on the daemon machine's clock and in its time zone, as T3 Code's `Schedule.ts`
//! reckons it.

use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use nullcode_protocol::{SHORTEST_INTERVAL, Schedule, ScheduledTask};
use std::time::{SystemTime, UNIX_EPOCH};

/// How long after a fixed time's run was due it is passed over as missed rather than run late.
const MISSED_AFTER: u64 = 10 * 60_000;

/// The time, in milliseconds since the Unix epoch, by the machine's clock.
pub(crate) fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
}

/// When `task` runs next after `from`: never while it is paused.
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

/// When `task` runs next after a run of it that did not finish, at `now`: a task that runs once counts from when that
/// run began, so that a run started by hand before its time does not use it up.
pub(crate) fn next_after_run(task: &ScheduledTask, now: u64) -> Option<u64> {
    let from = match task.schedule {
        Schedule::Once { .. } => task.last_run_at.unwrap_or(now),
        _ => now,
    };
    next_run(task, from)
}

/// Whether a run of `schedule` due at `due` is one the daemon missed at `now`, rather than one to run late: only a
/// fixed time's, and only well after it.
pub(crate) fn missed(schedule: &Schedule, due: u64, now: u64) -> bool {
    matches!(schedule, Schedule::FixedTime { .. }) && now.saturating_sub(due) > MISSED_AFTER
}

/// Whether `a` and `b` run at the same times, so that a task changed from one to the other keeps its next run.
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

/// The hour and minute of `text`, a time of day as `HH:MM`, or `H:MM`.
pub(crate) fn time_of_day_of(text: &str) -> Option<(i8, i8)> {
    let (hour, minute) = text.trim().split_once(':')?;
    let digits = |part: &str, most: i8, lengths: &[usize]| {
        let number = part.parse::<i8>().ok()?;
        (lengths.contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_digit()) && number <= most)
            .then_some(number)
    };
    Some((digits(hour, 23, &[1, 2])?, digits(minute, 59, &[2])?))
}

/// `at`, in milliseconds since the Unix epoch, as ISO 8601 writes it, in UTC.
pub(crate) fn iso(at: u64) -> String {
    let at = i64::try_from(at).ok().and_then(|at| Timestamp::from_millisecond(at).ok());
    at.map_or_else(String::new, |at| at.to_string())
}

/// The time `text` names, as ISO 8601 writes a date and time with its offset from UTC, which it must have, in
/// milliseconds since the Unix epoch.
pub(crate) fn from_iso(text: &str) -> Option<u64> {
    u64::try_from(text.trim().parse::<Timestamp>().ok()?.as_millisecond()).ok()
}

/// The name of the time zone the machine's clock keeps, as the IANA names it, or `UTC` for one it has no name of.
pub(crate) fn zone_name() -> String {
    TimeZone::system().iana_name().unwrap_or("UTC").to_owned()
}
