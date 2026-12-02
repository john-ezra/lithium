//! The limits on a claude.ai plan as Claude Code says them when asked, through the SDK's usage call, as T3 Code asks
//! for them: the five-hour window, the seven-day window of every model's use, and the weekly window of each family of
//! models the plan counts apart, such as Fable's, which what Claude Code says unasked during a turn cannot name. The
//! daemon asks a thread's adapter as each turn ends, and hears the answer whenever it next reads that adapter, so that
//! no turn waits on it; and, outside any turn, an adapter started only to ask.

use super::translate::{self, Answered, Each, lenient};
use crate::account::Account;
use lithium_protocol::{Limit, Models, Used, Window};
use serde::Deserialize;
use serde_json::{Value, json};
use std::num::NonZeroU32;

const WEEK: u32 = 7 * 24 * 60;

/// What the adapter passes on of the SDK's answer: the windows Lithium reads, each with how much of it is used and when
/// it resets, and the name of the models a scoped one counts, and nothing else of the plan or the account.
pub(super) fn fields() -> Value {
    let window = ["utilization", "resets_at"];
    let scoped = ["display_name", "utilization", "resets_at"];
    json!([{"rate_limits": [{"five_hour": window, "seven_day": window, "model_scoped": scoped}]}])
}

/// The usage call of a thread's adapter, and the account of the thread's agent, which hears the answer.
pub(super) struct Usage {
    account: Option<Account>,
    /// The id of the call last made, until it is answered.
    asked: Option<u64>,
}

impl Usage {
    /// Asks of an adapter that runs a session for an agent whose account is `account`, if it runs one.
    pub(super) fn new(account: Option<Account>) -> Self {
        Self { account, asked: None }
    }

    /// The call that asks for the limits as the adapter's call `id`, or `None` for an adapter that runs no thread's
    /// session, which has no account to tell. An answer to a call made before this one is passed over.
    pub(super) fn ask(&mut self, id: u64) -> Option<Value> {
        self.account.as_ref()?;
        self.asked = Some(id);
        Some(json!({"type": "usage", "id": id, "fields": fields()}))
    }

    /// Hears `line`, which the adapter wrote, if it answers the call last made: what it says of the limits goes to the
    /// account. An answer that refuses, as one for an account that is not on a plan does, says nothing.
    pub(super) fn hear(&mut self, line: &str) {
        let (Some(account), Some(id)) = (&self.account, self.asked) else { return };
        let Some(answered) = translate::answer(line, id) else { return };
        self.asked = None;
        if let Answered::With(answer) = answered {
            account.hear(limits(answer));
        }
    }
}

/// The windows `answer` tells of, each in Lithium's own values. A scoped window of a family of models Lithium does not
/// know is not shown, since its name is the provider's to choose.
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

/// The family of models Claude Code names `name`, as a scoped window's label gives it.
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
    five_hour: Option<Said>,
    #[serde(default, deserialize_with = "lenient")]
    seven_day: Option<Said>,
    #[serde(default, deserialize_with = "lenient")]
    model_scoped: Option<Each<Scoped>>,
}

#[derive(Deserialize)]
struct Scoped {
    #[serde(default, deserialize_with = "lenient")]
    display_name: Option<String>,
    #[serde(flatten)]
    said: Said,
}

/// What the answer says of a window.
#[derive(Deserialize)]
struct Said {
    /// How much of the window is used, in percent, unlike the fraction Claude Code says during a turn.
    #[serde(default, deserialize_with = "lenient")]
    utilization: Option<f64>,
    /// When the window resets, in ISO 8601, unlike the seconds Claude Code says during a turn.
    #[serde(default, deserialize_with = "lenient")]
    resets_at: Option<String>,
}

impl Said {
    fn limit(self, window: Window) -> Option<Limit> {
        let resets = self.resets_at.and_then(|at| at.parse::<jiff::Timestamp>().ok());
        let resets = resets.and_then(|at| u64::try_from(at.as_second()).ok());
        Limit::new(window, self.utilization.and_then(Used::of_percent), resets)
    }
}
