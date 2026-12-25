//! What OpenAI's usage endpoint answers for an account signed in with ChatGPT, as a CLIProxyAPI proxy relays it. The
//! app-server gives a thread's own account the same limits in another shape, which [`super::translate::limits`] reads.

use crate::agent::reading::lenient;
use lithium_protocol::{Limit, UsedPercent, Window};
use serde::Deserialize;
use serde_json::Value;
use std::num::NonZeroU32;

/// A window is known by its length and never by its place: a plan with one window gives it first, whatever its length.
/// One that says no length is left out. `None` where the answer is not of the endpoint's shape, as an error's is not.
/// `received` is when it came, in seconds since the Unix epoch.
pub(crate) fn relayed(body: &str, received: u64) -> Option<Vec<Limit>> {
    let mut answer: serde_json::Map<String, Value> = serde_json::from_str(body).ok()?;
    // Null for an account no limit applies to.
    let limit: Option<RateLimit> = serde_json::from_value(answer.remove("rate_limit")?).ok()?;
    let said = |window: RelayedWindow| {
        let minutes = NonZeroU32::new(u32::try_from(window.limit_window_seconds? / 60).ok()?)?;
        let resets = window.reset_at.filter(|at| *at > 0).or_else(|| {
            let after = window.reset_after_seconds.filter(|after| *after > 0)?;
            i64::try_from(received).ok()?.checked_add(after)
        });
        let used = window.used_percent.and_then(UsedPercent::of_percent);
        Limit::new(Window { minutes, models: None }, used, resets.and_then(|at| u64::try_from(at).ok()))
    };
    let windows = limit.into_iter().flat_map(|limit| [limit.primary_window, limit.secondary_window]);
    Some(windows.flatten().filter_map(said).collect())
}

/// What it says of the plan, its credits and its spending is the account's, and is not read.
#[derive(Deserialize)]
struct RateLimit {
    #[serde(default, deserialize_with = "lenient")]
    primary_window: Option<RelayedWindow>,
    #[serde(default, deserialize_with = "lenient")]
    secondary_window: Option<RelayedWindow>,
}

#[derive(Deserialize)]
struct RelayedWindow {
    #[serde(default, deserialize_with = "lenient")]
    used_percent: Option<f64>,
    #[serde(default, deserialize_with = "lenient")]
    limit_window_seconds: Option<i64>,
    /// In seconds since the Unix epoch.
    #[serde(default, deserialize_with = "lenient")]
    reset_at: Option<i64>,
    #[serde(default, deserialize_with = "lenient")]
    reset_after_seconds: Option<i64>,
}
