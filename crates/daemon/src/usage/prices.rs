//! What each model costs through its provider's own API, from a list that comes with the daemon, which fetches none.
//! `bin/prices` makes the list again.

use lithium_protocol::{Cost, Tokens};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::LazyLock;

/// How fast the user had the provider answer, at a price.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speed {
    #[default]
    Standard,
    Priority,
    Ultrafast,
}

impl Speed {
    pub(super) fn is_standard(&self) -> bool {
        *self == Self::Standard
    }
}

#[derive(Deserialize)]
struct List {
    models: HashMap<String, Vec<Rate>>,
}

/// In US dollars per million tokens.
#[derive(Deserialize)]
struct Rate {
    /// For a request that sends more tokens than this.
    #[serde(default)]
    above: u64,
    #[serde(default)]
    speed: Speed,
    input: f64,
    cache_read: Option<f64>,
    cache_write: Option<f64>,
    /// Of what the cache keeps for an hour.
    hour_write: Option<f64>,
    output: f64,
}

static LIST: LazyLock<List> =
    LazyLock::new(|| serde_json::from_str(include_str!("prices.json")).expect("the list of prices reads"));

/// The prompt length past which the model costs more, where `prompt` is past one, and 0 otherwise.
pub(super) fn above(model: &str, prompt: u64) -> u64 {
    let rates = LIST.models.get(model).into_iter().flatten();
    rates.map(|rate| rate.above).filter(|above| *above < prompt).max().unwrap_or(0)
}

/// `None` for a model the list does not have.
pub(super) fn cost(model: &str, speed: Speed, above: u64, tokens: &Tokens, hour_writes: u64) -> Option<Cost> {
    Some(Rate::of(LIST.models.get(model)?, speed, above)?.cost(tokens, hour_writes))
}

impl Rate {
    /// A speed the list has no rate for costs what the standard one does.
    fn of(rates: &[Self], speed: Speed, above: u64) -> Option<&Self> {
        let at = |speed| rates.iter().filter(move |rate| rate.speed == speed && rate.above <= above);
        at(speed).max_by_key(|rate| rate.above).or_else(|| at(Speed::Standard).max_by_key(|rate| rate.above))
    }

    /// A cache the list has no rate for costs what sending the tokens afresh does.
    fn cost(&self, tokens: &Tokens, hour_writes: u64) -> Cost {
        // A dollar for a million tokens is a thousand billionths for each.
        let of = |tokens: u64, rate: f64| (tokens as f64 * rate * 1e3).round() as u64;
        let read = self.cache_read.unwrap_or(self.input);
        let write = self.cache_write.unwrap_or(self.input);
        let hour_writes = hour_writes.min(tokens.cache_write);
        Cost {
            input: of(tokens.input, self.input),
            cache_read: of(tokens.cache_read, read),
            cache_write: of(tokens.cache_write - hour_writes, write)
                + of(hour_writes, self.hour_write.unwrap_or(write)),
            output: of(tokens.output, self.output),
            unsplit: 0,
            saved: of(tokens.cache_read, self.input - read),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_of_token_is_priced_at_its_own_rate_for_the_speed_and_the_length_of_the_prompt() {
        // Rates that no list changes under the test.
        let rate = |above, speed, times| Rate {
            above,
            speed,
            input: 2.0 * times,
            cache_read: Some(0.1 * times),
            cache_write: Some(2.5 * times),
            hour_write: Some(4.0 * times),
            output: 10.0 * times,
        };
        let rates = [
            rate(0, Speed::Standard, 1.0),
            rate(0, Speed::Priority, 2.0),
            rate(272_000, Speed::Standard, 3.0),
            rate(272_000, Speed::Priority, 6.0),
        ];
        let million = 1_000_000;
        let tokens =
            Tokens { input: million, cache_read: million, cache_write: million, output: million, ..Tokens::NONE };
        let cost = |speed, above| Rate::of(&rates, speed, above).unwrap().cost(&tokens, million / 2);
        let dollars = |speed, above| cost(speed, above).total() as f64 / 1e9;

        assert_eq!(dollars(Speed::Standard, 0), 2.0 + 0.1 + 1.25 + 2.0 + 10.0);
        assert_eq!(dollars(Speed::Priority, 0), 2.0 * 15.35);
        assert_eq!(dollars(Speed::Priority, 272_000), 6.0 * 15.35);
        assert_eq!(dollars(Speed::Ultrafast, 272_000), 3.0 * 15.35);
    }
}
