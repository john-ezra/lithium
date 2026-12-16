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
