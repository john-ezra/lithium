use serde::{Deserialize, Serialize};
use std::ops::AddAssign;

/// How many of each kind, none of them counted in two of the first four.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    /// What the model was sent that its provider's cache neither gave nor kept.
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
    /// Already in `output`. `None` where the provider did not say it of all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<u64>,
}

impl Tokens {
    pub const NONE: Self = Self { input: 0, cache_read: 0, cache_write: 0, output: 0, thinking: Some(0) };

    pub fn total(&self) -> u64 {
        self.input + self.cache_read + self.cache_write + self.output
    }
}

impl AddAssign for Tokens {
    fn add_assign(&mut self, more: Self) {
        self.input += more.input;
        self.cache_read += more.cache_read;
        self.cache_write += more.cache_write;
        self.output += more.output;
        self.thinking = self.thinking.zip(more.thinking).map(|(held, more)| held + more);
    }
}

/// What one model has used in a thread, its agent's own subagents included where the agent's provider counts them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelUsage {
    pub model: String,
    pub tokens: Tokens,
    /// In billionths of a US dollar, what the provider would charge for them through its API, which is not what a plan
    /// costs. `None` where the model's price is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<u64>,
}

/// In billionths of a US dollar, what a provider would charge for tokens through its API, which is not what a plan
/// costs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cost {
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
    /// What the provider said it costs, where no price is known to tell what each kind of token came to.
    pub unsplit: u64,
    /// No part of the cost: how much more the tokens read from the cache would have cost sent afresh.
    pub saved: u64,
}

impl Cost {
    pub fn total(&self) -> u64 {
        self.input + self.cache_read + self.cache_write + self.output + self.unsplit
    }
}

impl AddAssign for Cost {
    fn add_assign(&mut self, more: Self) {
        self.input += more.input;
        self.cache_read += more.cache_read;
        self.cache_write += more.cache_write;
        self.output += more.output;
        self.unsplit += more.unsplit;
        self.saved += more.saved;
    }
}

/// What a daemon's threads used, those deleted since included.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageReport {
    pub used: Vec<PeriodUsage>,
    pub threads: Vec<PeriodThreads>,
    /// Only in the local daemon's reply. Never included in the two lists above.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cached: Vec<CachedUsage>,
}

/// Last confirmed by the owner, in milliseconds since the epoch. No confirmation means no figures yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedUsage {
    pub machine: String,
    pub confirmed: Option<u64>,
    pub used: Vec<PeriodUsage>,
    pub threads: Vec<PeriodThreads>,
}

/// How many threads of one provider were last used in one of the periods asked for. Each thread is counted once, so
/// those used since a period began are the counts of it and every later one together.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodThreads {
    /// Its place among those asked for.
    pub period: usize,
    /// By the name of its first account.
    pub provider: String,
    pub threads: u64,
}

/// What one model used in one of the periods asked for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodUsage {
    /// Its place among those asked for.
    pub period: usize,
    /// By the name of its first account.
    pub provider: String,
    pub model: String,
    pub tokens: Tokens,
    /// `None` where the model's price is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
}
