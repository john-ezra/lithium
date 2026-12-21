//! How the numbers of what agents use read, and the times they are told at.

pub fn tokens(count: u64) -> String {
    let tenths = |value: f64, unit: &str| format!("{}{unit}", format!("{value:.1}").trim_end_matches(".0"));
    if count < 1_000 {
        count.to_string()
    } else if count < 10_000 {
        tenths(count as f64 / 1_000.0, "k")
    } else if count < 999_500 {
        format!("{}k", (count as f64 / 1_000.0).round())
    } else if count < 999_950_000 {
        tenths(count as f64 / 1_000_000.0, "m")
    } else {
        tenths(count as f64 / 1_000_000_000.0, "b")
    }
}

/// Of billionths of a US dollar. What is under a cent says so, since nothing would say it was free.
pub fn dollars(billionths: u64) -> String {
    let cents = (billionths + 5_000_000) / 10_000_000;
    if cents == 0 && billionths > 0 {
        return "<$0.01".to_owned();
    }
    format!("${}.{:02}", grouped(cents / 100), cents % 100)
}

/// As "1,145".
pub fn grouped(count: u64) -> String {
    let digits = count.to_string();
    let threes: Vec<&str> =
        digits.as_bytes().rchunks(3).rev().map(|digits| std::str::from_utf8(digits).unwrap_or_default()).collect();
    threes.join(",")
}

/// Seconds since the Unix epoch, as "2026-12-21 14:05" in this machine's time zone.
pub fn clock(at: u64) -> String {
    let at = i64::try_from(at).ok().and_then(|at| jiff::Timestamp::from_second(at).ok());
    let at = at.unwrap_or(jiff::Timestamp::UNIX_EPOCH).to_zoned_datetime(jiff::tz::TimeZone::system());
    at.strftime("%Y-%m-%d %H:%M").to_string()
}
