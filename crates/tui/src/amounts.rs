//! How the numbers of what agents use read.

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
    let whole = (cents / 100).to_string();
    let grouped: Vec<&str> =
        whole.as_bytes().rchunks(3).rev().map(|digits| std::str::from_utf8(digits).unwrap_or_default()).collect();
    format!("${}.{:02}", grouped.join(","), cents % 100)
}
