//! Claude Code's session totals include its subagents. A result gives them at the end of a turn. During longer
//! turns we ask for the same totals after activity, so each reading only adds what changed since the previous one.
//! Some versions carry totals through a resume or fork. Ask where those sessions start before sending any work.

use super::subagents::Activity;
use super::translate::{self, CallAnswer};
use crate::agent::reading::lenient;
use crate::child::ANSWER_WITHIN;
use crate::usage::Count;
use lithium_protocol::Tokens;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;
use tokio::time::Instant;

// A usage call can also fetch plan limits. Group nearby messages, with a shorter wait when a subagent finishes.
const AFTER_WORK: Duration = Duration::from_secs(10);
const AFTER_TASK: Duration = Duration::from_secs(1);

pub(super) struct Totals {
    /// What each model had used by the last count. `None` until a session taken up has said where it starts.
    counted: Option<HashMap<String, Total>>,
    /// Only the latest call can advance the count. A result supersedes even that call.
    asked: Option<(u64, Instant)>,
    refresh: Option<Instant>,
}

impl Totals {
    /// Of a session that starts with its adapter, and so from nothing.
    pub(super) fn new() -> Self {
        Self { counted: Some(HashMap::new()), asked: None, refresh: None }
    }

    /// The session is one taken up, so nothing is counted until it has said its total, in answer to the call returned.
    pub(super) fn resume(&mut self, id: u64) -> Value {
        self.counted = None;
        self.ask(id)
    }

    pub(super) fn ask(&mut self, id: u64) -> Value {
        self.asked = Some((id, Instant::now() + ANSWER_WITHIN));
        json!({"type": "usage", "id": id, "fields": [{"session": ["model_usage"]}]})
    }

    /// Wait only for work not yet covered by a result. Give an outstanding call time to answer first.
    pub(super) async fn due(&mut self) {
        let Some(at) = self.refresh else { return std::future::pending().await };
        let at = self.asked.map_or(at, |(_, until)| at.max(until));
        tokio::time::sleep_until(at).await;
        self.refresh = None;
    }

    pub(super) fn activity(&mut self, activity: Activity) {
        if self.counted.is_none() {
            // A late starting total may already include this turn. Wait for a result to establish the next baseline.
            self.asked = None;
            return;
        }
        let after = match activity {
            Activity::Reply | Activity::SubagentProgress => AFTER_WORK,
            Activity::SubagentFinished => AFTER_TASK,
        };
        let at = Instant::now() + after;
        self.refresh = Some(self.refresh.map_or(at, |due| due.min(at)));
    }

    /// Every line must be heard, including work a background agent does between turns.
    pub(super) fn hear(&mut self, line: &str) -> Vec<Count> {
        if let Some((id, _)) = self.asked
            && line.contains("\"call_")
            && let Some(answered) = translate::answer(line, id)
        {
            self.asked = None;
            // An empty session is a valid starting point, but cannot undo work already counted.
            if let CallAnswer::With(answer) = answered
                && let Ok(Answer { session }) = serde_json::from_value(answer)
                && (self.counted.is_none() || !session.model_usage.is_empty())
            {
                return self.record(session.model_usage);
            }
            return Vec::new();
        }
        // Most lines are streaming fragments or tool output, some of it large.
        if !line.contains("\"modelUsage\"") {
            return Vec::new();
        }
        let Ok(Line::Result { model_usage: Some(totals) }) = serde_json::from_str(line) else {
            return Vec::new();
        };
        if totals.is_empty() {
            return Vec::new();
        }
        self.asked = None;
        self.refresh = None;
        self.record(totals)
    }

    fn record(&mut self, totals: HashMap<String, Total>) -> Vec<Count> {
        let Some(before) = self.counted.replace(totals.clone()) else { return Vec::new() };
        // Anything less than before means that Claude Code has begun counting again.
        let more = totals.iter().map(|(model, total)| match before.get(model) {
            Some(before) => total.since(before),
            None => Some(total.clone()),
        });
        let more: Option<Vec<Total>> = more.collect();
        let more = more.unwrap_or_else(|| totals.values().cloned().collect());
        totals.keys().zip(more).map(|(model, used)| used.count(model)).collect()
    }
}

#[derive(Deserialize)]
struct Answer {
    session: Session,
}

#[derive(Deserialize)]
struct Session {
    model_usage: HashMap<String, Total>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Line {
    Result {
        #[serde(default, rename = "modelUsage", deserialize_with = "lenient")]
        model_usage: Option<HashMap<String, Total>>,
    },
    #[serde(other)]
    Other,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Total {
    input_tokens: u64,
    output_tokens: u64,
    cache_read_input_tokens: u64,
    cache_creation_input_tokens: u64,
    /// Of those created, the ones kept for an hour. A Claude Code older than this and the next does not say them.
    #[serde(default, rename = "cacheCreationEphemeral1hInputTokens", deserialize_with = "lenient")]
    hour_writes: Option<u64>,
    /// Within `output_tokens`.
    #[serde(default, deserialize_with = "lenient")]
    thinking_tokens: Option<u64>,
    /// In US dollars, by Claude Code's own list or the organization's.
    #[serde(default, rename = "costUSD", deserialize_with = "lenient")]
    cost: Option<f64>,
    /// `unknown` where Claude Code has no price for the model and `cost` is another's.
    #[serde(default, deserialize_with = "lenient")]
    cost_basis: Option<String>,
    /// The model's plain name, where the name it was asked for by is another.
    #[serde(default, deserialize_with = "lenient")]
    canonical_model: Option<String>,
}

impl Total {
    /// `None` where any of it is less than before.
    fn since(&self, before: &Self) -> Option<Self> {
        let optional = |now: Option<u64>, before: Option<u64>| Some(now?.saturating_sub(before.unwrap_or(0)));
        Some(Self {
            input_tokens: self.input_tokens.checked_sub(before.input_tokens)?,
            output_tokens: self.output_tokens.checked_sub(before.output_tokens)?,
            cache_read_input_tokens: self.cache_read_input_tokens.checked_sub(before.cache_read_input_tokens)?,
            cache_creation_input_tokens: self
                .cache_creation_input_tokens
                .checked_sub(before.cache_creation_input_tokens)?,
            hour_writes: optional(self.hour_writes, before.hour_writes),
            thinking_tokens: optional(self.thinking_tokens, before.thinking_tokens),
            cost: self.cost.map(|cost| (cost - before.cost.unwrap_or(0.0)).max(0.0)),
            ..self.clone()
        })
    }

    fn count(&self, asked_for: &str) -> Count {
        // A suffix in brackets names a setting of the model, such as the size of its window, and not another model.
        let plain = asked_for.split('[').next().unwrap_or(asked_for);
        let tokens = Tokens {
            input: self.input_tokens,
            cache_read: self.cache_read_input_tokens,
            cache_write: self.cache_creation_input_tokens,
            output: self.output_tokens,
            thinking: self.thinking_tokens,
        };
        let guessed = self.cost_basis.as_deref() == Some("unknown");
        let cost = self.cost.filter(|_| !guessed).map(|dollars| (dollars * 1e9).round() as u64);
        let hour_writes = self.hour_writes.unwrap_or(0);
        Count { hour_writes, cost, ..Count::of(self.canonical_model.as_deref().unwrap_or(plain), tokens) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn totals(opus: [u64; 4], cost: f64) -> Value {
        let [input, cache_write, cache_read, output] = opus;
        json!({"claude-opus-5-5[1m]": {"inputTokens": input, "cacheCreationInputTokens": cache_write,
            "cacheReadInputTokens": cache_read, "outputTokens": output, "thinkingTokens": 5, "costUSD": cost}})
    }

    fn result(totals: &Value) -> String {
        json!({"type": "result", "subtype": "success", "modelUsage": totals}).to_string()
    }

    fn used(counts: &[Count]) -> Vec<(&str, u64, Option<u64>)> {
        counts.iter().map(|count| (count.model.as_str(), count.tokens.total(), count.cost)).collect()
    }

    #[test]
    fn a_session_taken_up_is_counted_from_the_total_it_had_and_each_turn_from_the_one_before() {
        let mut session = Totals::new();
        session.resume(7);
        let answer = json!({"session": {"model_usage": totals([100, 200, 3_000, 40], 1.0)}});

        assert_eq!(session.hear(&json!({"type": "call_result", "id": 7, "result": answer}).to_string()), []);
        session.activity(Activity::Reply);
        let first = session.hear(&result(&totals([101, 202, 3_003, 44], 1.5)));
        assert_eq!(used(&first), [("claude-opus-5-5", 10, Some(500_000_000))]);
        assert_eq!(session.hear(&result(&json!({}))), []);
        let second = session.hear(&result(&totals([102, 202, 3_003, 44], 1.75)));
        assert_eq!(used(&second), [("claude-opus-5-5", 1, Some(250_000_000))]);
        let again = session.hear(&result(&totals([1, 2, 3, 4], 0.25)));
        assert_eq!(used(&again), [("claude-opus-5-5", 10, Some(250_000_000))]);

        // Said too late to tell this turn's from it.
        session.resume(8);
        session.activity(Activity::Reply);
        assert_eq!(session.hear(&json!({"type": "call_result", "id": 8, "result": answer}).to_string()), []);
        assert_eq!(session.hear(&result(&totals([101, 202, 3_003, 44], 1.5))), []);
        assert_eq!(used(&session.hear(&result(&totals([102, 202, 3_003, 44], 1.75))))[0].1, 1);
    }

    #[test]
    fn a_late_live_reading_cannot_count_the_same_work_again_after_a_result() {
        let mut session = Totals::new();
        session.ask(1);
        session.hear(&result(&totals([10, 0, 0, 5], 0.5)));
        let earlier = json!({"session": {"model_usage": totals([5, 0, 0, 1], 0.25)}});
        assert_eq!(session.hear(&json!({"type": "call_result", "id": 1, "result": earlier}).to_string()), []);
        let next = session.hear(&result(&totals([12, 0, 0, 6], 0.6)));
        assert_eq!(used(&next), [("claude-opus-5-5", 3, Some(100_000_000))]);
    }
}
