//! Only this call names the weekly window of each family of models a plan counts apart, which what Claude Code says
//! unasked during a turn cannot. The daemon asks as each turn ends and hears the answer whenever it next reads the
//! adapter, so that no turn waits on it.

use super::translate::{self, CallAnswer};
use crate::account::{Account, Subscription};
use crate::accounts::ProviderGeneration;
use crate::agent::reading::{Each, lenient};
use lithium_protocol::{Limit, Models, UsedPercent, Window};
use serde::Deserialize;
use serde_json::{Value, json};
use std::num::NonZeroU32;

const WEEK: u32 = 7 * 24 * 60;

/// Without this switch Claude Code scans unrelated recent transcripts.
pub(super) fn request() -> Value {
    json!({"subtype": "get_usage", "skip_behaviors": true})
}

pub(super) struct Usage {
    account: Option<(Account, ProviderGeneration)>,
    /// Who is signed in to the program, whose limits it tells of.
    signed_in: Option<Subscription>,
    /// Until it is answered. An answer to a call made before this one is passed over.
    asked: Option<u64>,
}

impl Usage {
    pub(super) fn new(account: Option<(Account, ProviderGeneration)>) -> Self {
        Self { account, signed_in: None, asked: None }
    }

    fn current(&self) -> Option<&Account> {
        self.account.as_ref().and_then(|(account, provider)| provider.current().then_some(account))
    }

    pub(super) fn enabled(&self) -> bool {
        self.account.as_ref().is_some_and(|(account, _)| account.launch_state().enabled())
    }

    /// As the program says once it has started.
    pub(super) fn run_as(&mut self, signed_in: Option<Subscription>) {
        self.signed_in = signed_in;
        if let Some(account) = self.current() {
            account.run_as(self.signed_in.clone());
        }
    }

    pub(super) fn report(&self, windows: Vec<Limit>) {
        if let Some(account) = self.current() {
            account.hear_as(self.signed_in.as_ref(), windows);
        }
    }

    /// `None` where the account is not to be asked, as while a proxy tells of its limits.
    pub(super) fn ask(&mut self, id: u64) -> Option<Value> {
        self.current().filter(|account| !account.relayed())?;
        self.asked = Some(id);
        Some(super::control(id, request()))
    }

    /// An answer that refuses, as one for an account that is not on a plan does, says nothing.
    pub(super) fn hear_envelope(&mut self, envelope: &translate::Envelope<'_>) {
        let Some(id) = self.asked else { return };
        if envelope.kind != "control_response" {
            return;
        }
        let Some(answered) = translate::answer_envelope(envelope, &id.to_string()) else { return };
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
    let scoped = limits.model_scoped.into_iter().flat_map(Each::readable);
    windows(
        limits.five_hour,
        limits.seven_day,
        scoped.map(|scoped| {
            let said = UsageWindow { utilization: scoped.utilization, resets_at: scoped.resets_at };
            (scoped.display_name, said)
        }),
    )
}

/// What Anthropic's usage endpoint answers for an account signed in to a plan, as a proxy relays it: the two
/// windows `get_usage` gives, and each family's weekly window among its `limits`. `None` where the answer is not of
/// that shape, as an error's is not.
pub(crate) fn relayed(body: &str) -> Option<Vec<Limit>> {
    let answer: serde_json::Map<String, Value> = serde_json::from_str(body).ok()?;
    if !["five_hour", "seven_day", "limits"].iter().any(|member| answer.contains_key(*member)) {
        return None;
    }
    let usage: Relayed = serde_json::from_value(Value::Object(answer)).ok()?;
    let scoped = usage.limits.into_iter().flat_map(Each::readable).filter_map(|limit| {
        let name = limit.scope?.model?.display_name;
        let said = UsageWindow { utilization: limit.percent, resets_at: limit.resets_at };
        (limit.kind.as_deref() == Some("weekly_scoped")).then_some((name, said))
    });
    Some(windows(usage.five_hour, usage.seven_day, scoped))
}

fn windows(
    five_hour: Option<UsageWindow>,
    seven_day: Option<UsageWindow>,
    scoped: impl Iterator<Item = (Option<String>, UsageWindow)>,
) -> Vec<Limit> {
    let window =
        |minutes: u32, models| Window { minutes: NonZeroU32::new(minutes).expect("a window spans time"), models };
    let overall = [(five_hour, window(5 * 60, None)), (seven_day, window(WEEK, None))];
    let overall = overall.into_iter().filter_map(|(said, window)| said?.limit(window));
    let scoped = scoped.filter_map(|(name, said)| said.limit(window(WEEK, Some(family(name.as_deref()?)?))));
    overall.chain(scoped).collect()
}

pub(crate) fn family(name: &str) -> Option<Models> {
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

/// Definition of the endpoint's answer, of which only the windows are read: what it says of spending and credits is
/// the account's.
#[derive(Deserialize)]
struct Relayed {
    #[serde(default, deserialize_with = "lenient")]
    five_hour: Option<UsageWindow>,
    #[serde(default, deserialize_with = "lenient")]
    seven_day: Option<UsageWindow>,
    #[serde(default, deserialize_with = "lenient")]
    limits: Option<Each<RelayedLimit>>,
}

#[derive(Deserialize)]
struct RelayedLimit {
    #[serde(default, deserialize_with = "lenient")]
    kind: Option<String>,
    /// In percent, as a window's `utilization` is.
    #[serde(default, deserialize_with = "lenient")]
    percent: Option<f64>,
    #[serde(default, deserialize_with = "lenient")]
    resets_at: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    scope: Option<Scope>,
}

#[derive(Deserialize)]
struct Scope {
    #[serde(default, deserialize_with = "lenient")]
    model: Option<ScopedModel>,
}

#[derive(Deserialize)]
struct ScopedModel {
    #[serde(default, deserialize_with = "lenient")]
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct ModelWindow {
    #[serde(default, deserialize_with = "lenient")]
    display_name: Option<String>,
    /// In percent, unlike the fraction Claude Code says during a turn.
    #[serde(default, deserialize_with = "lenient")]
    utilization: Option<f64>,
    /// In ISO 8601, unlike the seconds Claude Code says during a turn.
    #[serde(default, deserialize_with = "lenient")]
    resets_at: Option<String>,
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
