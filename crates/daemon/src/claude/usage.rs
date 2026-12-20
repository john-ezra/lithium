//! Only this call names the weekly window of each family of models a plan counts apart, which what Claude Code says
//! unasked during a turn cannot. The daemon asks as each turn ends and hears the answer whenever it next reads the
//! adapter, so that no turn waits on it.

use super::translate::{self, CallAnswer};
use crate::account::Account;
use crate::accounts::ProviderGeneration;
use crate::agent::reading::{Each, lenient};
use lithium_protocol::{Limit, Models, UsedPercent, Window};
use serde::Deserialize;
use serde_json::{Value, json};
use std::num::NonZeroU32;

const WEEK: u32 = 7 * 24 * 60;

/// Only these fields of the SDK's answer pass the adapter, and nothing else of the plan or the account.
pub(super) fn fields() -> Value {
    let window = ["utilization", "resets_at"];
    let scoped = ["display_name", "utilization", "resets_at"];
    json!([{"rate_limits": [{"five_hour": window, "seven_day": window, "model_scoped": scoped}]}])
}

pub(super) struct Usage {
    account: Option<(Account, ProviderGeneration)>,
    /// Until it is answered. An answer to a call made before this one is passed over.
    asked: Option<u64>,
}

impl Usage {
    pub(super) fn new(account: Option<(Account, ProviderGeneration)>) -> Self {
        Self { account, asked: None }
    }

    fn current(&self) -> Option<&Account> {
        self.account.as_ref().and_then(|(account, provider)| provider.current().then_some(account))
    }

    pub(super) fn enabled(&self) -> bool {
        self.account.as_ref().is_some_and(|(account, _)| *account.enabled().borrow())
    }

    pub(super) fn report(&self, windows: Vec<Limit>) {
        if let Some(account) = self.current() {
            account.hear(windows);
        }
    }

    pub(super) fn ask(&mut self, id: u64) -> Option<Value> {
        self.current()?;
        self.asked = Some(id);
        Some(json!({"type": "usage", "id": id, "fields": fields()}))
    }

    /// An answer that refuses, as one for an account that is not on a plan does, says nothing.
    pub(super) fn hear(&mut self, line: &str) {
        let Some(id) = self.asked else { return };
        let Some(answered) = translate::answer(line, id) else { return };
        self.asked = None;
        if let CallAnswer::With(answer) = answered {
            self.report(limits(answer));
        }
    }
}

/// A scoped window of a family of models Lithium does not know is not shown, since its name is the provider's to
/// choose.
pub(super) fn limits(answer: Value) -> Vec<Limit> {
    let Ok(Answer { rate_limits: Some(limits) }) = serde_json::from_value(answer) else { return Vec::new() };
    let window =
        |minutes: u32, models| Window { minutes: NonZeroU32::new(minutes).expect("a window spans time"), models };
    let overall = [(limits.five_hour, window(5 * 60, None)), (limits.seven_day, window(WEEK, None))];
    let overall = overall.into_iter().filter_map(|(said, window)| said?.limit(window));
    let scoped = limits.model_scoped.into_iter().flat_map(Each::readable).filter_map(|scoped| {
        let models = family(scoped.display_name.as_deref()?)?;
        scoped.said.limit(window(WEEK, Some(models)))
    });
    overall.chain(scoped).collect()
}

fn family(name: &str) -> Option<Models> {
    let name = name.trim();
    let named = |family: &str| name.eq_ignore_ascii_case(family);
    if named("Fable") {
        Some(Models::Fable)
    } else if named("Opus") {
        Some(Models::Opus)
    } else if named("Sonnet") {
        Some(Models::Sonnet)
    } else {
        None
    }
}

#[derive(Deserialize)]
struct Answer {
    /// `None` where plan limits do not apply, as for an API key.
    #[serde(default, deserialize_with = "lenient")]
    rate_limits: Option<RateLimits>,
}

#[derive(Deserialize)]
struct RateLimits {
    #[serde(default, deserialize_with = "lenient")]
    five_hour: Option<UsageWindow>,
    #[serde(default, deserialize_with = "lenient")]
    seven_day: Option<UsageWindow>,
    #[serde(default, deserialize_with = "lenient")]
    model_scoped: Option<Each<ModelWindow>>,
}

#[derive(Deserialize)]
struct ModelWindow {
    #[serde(default, deserialize_with = "lenient")]
    display_name: Option<String>,
    #[serde(flatten)]
    said: UsageWindow,
}

#[derive(Deserialize)]
struct UsageWindow {
    /// In percent, unlike the fraction Claude Code says during a turn.
    #[serde(default, deserialize_with = "lenient")]
    utilization: Option<f64>,
    /// In ISO 8601, unlike the seconds Claude Code says during a turn.
    #[serde(default, deserialize_with = "lenient")]
    resets_at: Option<String>,
}

impl UsageWindow {
    fn limit(self, window: Window) -> Option<Limit> {
        let resets = self.resets_at.and_then(|at| at.parse::<jiff::Timestamp>().ok());
        let resets = resets.and_then(|at| u64::try_from(at.as_second()).ok());
        Limit::new(window, self.utilization.and_then(UsedPercent::of_percent), resets)
    }
}
