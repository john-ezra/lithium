//! Claude Code says, as each turn ends, what every model has used since the session began, subagents included. A session
//! resumed goes on from the total it had, and a fork from the total of the session it was forked from, in some versions
//! and not in others. So a session taken up is asked its total before it is sent its first message, and only what is
//! more than that is counted.

use super::translate::{self, CallAnswer};
use crate::agent::reading::lenient;
use crate::usage::Count;
use lithium_protocol::Tokens;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

pub(super) struct Totals {
    /// What each model had used by the last count. `None` until a session taken up has said where it starts.
    counted: Option<HashMap<String, Total>>,
    asked: Option<u64>,
}

impl Totals {
    /// Of a session that starts with its adapter, and so from nothing.
    pub(super) fn new() -> Self {
        Self { counted: Some(HashMap::new()), asked: None }
    }

    /// The session is one taken up, so nothing is counted until it has said its total, in answer to the call returned.
    pub(super) fn ask(&mut self, id: u64) -> Value {
        (self.counted, self.asked) = (None, Some(id));
        json!({"type": "usage", "id": id, "fields": [{"session": ["model_usage"]}]})
    }

    /// Returns what is new in the line. Every line must be heard, whichever turn it is of. Where the session has not
    /// said its total before Claude replies the turn goes uncounted, since what the session says from then on may hold
    /// some of it.
    pub(super) fn hear(&mut self, line: &str) -> Vec<Count> {
        if let Some(id) = self.asked {
            if let Some(answered) = translate::answer(line, id) {
                self.asked = None;
                if let CallAnswer::With(answer) = answered {
                    self.counted = serde_json::from_value(answer).ok().map(|Answer { session }| session.model_usage);
                }
                return Vec::new();
            }
            if matches!(serde_json::from_str(line), Ok(Line::Assistant)) {
                self.asked = None;
            }
        }
        // Looked for first, since most lines are no result and some are long.
        if !line.contains("\"modelUsage\"") {
            return Vec::new();
        }
        let Ok(Line::Result { model_usage: Some(totals) }) = serde_json::from_str(line) else {
            return Vec::new();
        };
        // A turn that failed before Claude was asked anything may say no totals at all.
        if totals.is_empty() {
            return Vec::new();
        }
        self.asked = None;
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
    Assistant,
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
        session.ask(7);
        let answer = json!({"session": {"model_usage": totals([100, 200, 3_000, 40], 1.0)}});
        let reply = json!({"type": "assistant", "message": {}}).to_string();

        assert_eq!(session.hear(&json!({"type": "call_result", "id": 7, "result": answer}).to_string()), []);
        assert_eq!(session.hear(&reply), []);
        let first = session.hear(&result(&totals([101, 202, 3_003, 44], 1.5)));
        assert_eq!(used(&first), [("claude-opus-5-5", 10, Some(500_000_000))]);
        assert_eq!(session.hear(&result(&json!({}))), []);
        let second = session.hear(&result(&totals([102, 202, 3_003, 44], 1.75)));
        assert_eq!(used(&second), [("claude-opus-5-5", 1, Some(250_000_000))]);
        let again = session.hear(&result(&totals([1, 2, 3, 4], 0.25)));
        assert_eq!(used(&again), [("claude-opus-5-5", 10, Some(250_000_000))]);

        // Said too late to tell this turn's from it.
        session.ask(8);
        assert_eq!(session.hear(&reply), []);
        assert_eq!(session.hear(&json!({"type": "call_result", "id": 8, "result": answer}).to_string()), []);
        assert_eq!(session.hear(&result(&totals([101, 202, 3_003, 44], 1.5))), []);
        assert_eq!(used(&session.hear(&result(&totals([102, 202, 3_003, 44], 1.75))))[0].1, 1);
    }
}
