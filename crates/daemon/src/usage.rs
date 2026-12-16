//! What threads' agents used, as their providers count it while Lithium runs them. No transcript a provider keeps is
//! read, so nothing used outside Lithium is counted.
//!
//! A thread's file keeps each count, and the prices are put to them as they are read, so that a later release's prices
//! correct what an earlier one showed. A deleted thread's counts outlive it in totals by the hour, which say nothing
//! of the thread.

pub(crate) mod prices;

use lithium_protocol::{ModelUsage, Tokens};
pub use prices::Speed;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::Path;
use std::{fs, io};

const HOUR: u64 = 60 * 60 * 1000;

/// What one model used, as its provider counted it, with what its price turns on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Count {
    pub model: String,
    pub tokens: Tokens,
    /// Of the cache writes, those kept for an hour, which cost more.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub hour_writes: u64,
    #[serde(default, skip_serializing_if = "Speed::is_standard")]
    pub speed: Speed,
    /// How many tokens the request sent, where the count is of one; some models cost more past a length.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub prompt: u64,
    /// In billionths of a US dollar, where the provider says it, which is then taken in place of the list's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<u64>,
}

impl Count {
    pub fn of(model: &str, tokens: Tokens) -> Self {
        Self { model: model.to_owned(), tokens, hour_writes: 0, speed: Speed::Standard, prompt: 0, cost: None }
    }
}

/// A line of the thread's file, for each time its agent's provider counted. Only the daemon reads it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename = "used")]
pub(crate) struct Used {
    /// Milliseconds since the Unix epoch by the daemon's clock.
    pub at: u64,
    pub provider: String,
    pub counts: Vec<Count>,
}

/// Whatever is priced alike, and shown apart.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Slot {
    /// Counted from the Unix epoch.
    hour: u64,
    provider: String,
    model: String,
    #[serde(default, skip_serializing_if = "Speed::is_standard")]
    speed: Speed,
    /// The prompt length past which the list had the model cost more, where the requests were longer.
    #[serde(default, skip_serializing_if = "is_zero")]
    above: u64,
    /// The provider said what it cost.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    told: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Sum {
    tokens: Tokens,
    #[serde(default, skip_serializing_if = "is_zero")]
    hour_writes: u64,
    /// As the provider said it, and 0 where it did not.
    #[serde(default, skip_serializing_if = "is_zero")]
    cost: u64,
}

/// A thread's, or that of every thread deleted.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Usage(BTreeMap<Slot, Sum>);

impl Usage {
    pub(crate) fn add(&mut self, used: Used) {
        for Count { model, tokens, hour_writes, speed, prompt, cost } in used.counts {
            let above = prices::above(&model, prompt);
            let (hour, provider, told) = (used.at / HOUR, used.provider.clone(), cost.is_some());
            let slot = Slot { hour, provider, model, speed, above, told };
            self.sum(slot, Sum { tokens, hour_writes, cost: cost.unwrap_or(0) });
        }
    }

    fn sum(&mut self, slot: Slot, more: Sum) {
        let held = self.0.entry(slot).or_insert(Sum { tokens: Tokens::NONE, hour_writes: 0, cost: 0 });
        held.tokens += more.tokens;
        held.hour_writes += more.hour_writes;
        held.cost += more.cost;
    }

    /// The dearest first, and those without a price last.
    pub(crate) fn by_model(&self) -> Vec<ModelUsage> {
        let mut models: BTreeMap<&str, (Tokens, Option<u64>)> = BTreeMap::new();
        for (slot, sum) in &self.0 {
            let (tokens, cost) = models.entry(&slot.model).or_insert((Tokens::NONE, None));
            *tokens += sum.tokens;
            let more = if slot.told {
                Some(sum.cost)
            } else {
                prices::cost(&slot.model, slot.speed, slot.above, &sum.tokens, sum.hour_writes)
            };
            *cost = cost.map_or(more, |held| Some(held + more.unwrap_or(0)));
        }
        let said = |(model, (tokens, cost)): (&str, _)| ModelUsage { model: model.to_owned(), tokens, cost };
        let mut models: Vec<_> = models.into_iter().map(said).collect();
        models.sort_by_key(|used| Reverse((used.cost, used.tokens.total())));
        models
    }
}

/// What every deleted thread used, by the hour and the model, and how many threads they were. Nothing in it says which
/// thread any of it was, and nothing finer than the hour.
#[derive(Serialize, Deserialize)]
struct Kept {
    version: u32,
    used: Vec<KeptUse>,
    threads: Vec<KeptThreads>,
}

const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct KeptUse {
    #[serde(flatten)]
    slot: Slot,
    #[serde(flatten)]
    sum: Sum,
}

/// Each thread counts once, in the last hour it was used in, so that those used since any hour are the sum from there.
#[derive(Serialize, Deserialize)]
struct KeptThreads {
    hour: u64,
    provider: String,
    threads: u64,
}

/// Adds a deleted thread's to the totals in the file. The error leaves the file as it was. Blocks on the disk.
pub(crate) fn keep(path: &Path, of: Usage) -> io::Result<()> {
    let Some((last, _)) = of.0.last_key_value() else { return Ok(()) };
    let (hour, provider) = (last.hour, last.provider.clone());
    let mut kept = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<Kept>(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Kept { version: VERSION, used: Vec::new(), threads: Vec::new() }
        }
        Err(error) => return Err(error),
    };
    if kept.version != VERSION {
        return Err(io::Error::other("it was written by another version of lithiumd"));
    }
    let mut totals = of;
    for KeptUse { slot, sum } in std::mem::take(&mut kept.used) {
        totals.sum(slot, sum);
    }
    kept.used = totals.0.into_iter().map(|(slot, sum)| KeptUse { slot, sum }).collect();
    match kept.threads.iter_mut().find(|held| held.hour == hour && held.provider == provider) {
        Some(held) => held.threads += 1,
        None => kept.threads.push(KeptThreads { hour, provider, threads: 1 }),
    }
    crate::store::replace(path, &serde_json::to_vec(&kept)?)
}

fn is_zero(count: &u64) -> bool {
    *count == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::{TestDirectory, started};
    use crate::store::{Origin, Store};
    use lithium_protocol::{SendId, ThreadId};

    fn of(tokens: u64) -> Tokens {
        Tokens { output: tokens, ..Tokens::NONE }
    }

    fn used(store: &Store, counts: [(u64, u64); 2]) -> ThreadId {
        let stored = store.create("codex_work", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        for (hour, tokens) in counts {
            let counts = vec![Count::of("gpt-6.2-sol", of(tokens))];
            assert!(stored.journal.used(&Used { at: hour * HOUR + 1, provider: "codex".to_owned(), counts }));
        }
        stored.thread.id
    }

    #[tokio::test]
    async fn what_a_thread_used_is_read_back_with_it_and_joins_the_totals_once_it_is_deleted() {
        let directory = TestDirectory::new();
        let store = started(&directory);
        let threads = [used(&store, [(5, 100), (6, 10)]), used(&store, [(6, 1), (6, 2)])];
        store.close();
        drop(store);

        let store = started(&directory);
        for thread in threads {
            let mut stored = store.resume(store.load(thread).unwrap());
            assert_eq!(stored.thread.usage, stored.usage.by_model());
            store.delete(thread, &stored.journal, &mut stored.usage).unwrap();
        }

        let kept: Kept = serde_json::from_slice(&fs::read(directory.state().join("usage.json")).unwrap()).unwrap();
        let of_hour = |KeptUse { slot, sum }: &KeptUse| (slot.hour, slot.provider.clone(), sum.tokens);
        let totals: Vec<_> = kept.used.iter().map(of_hour).collect();
        assert_eq!(totals, [(5, "codex".to_owned(), of(100)), (6, "codex".to_owned(), of(13))]);
        let threads: Vec<_> = kept.threads.iter().map(|kept| (kept.hour, kept.threads)).collect();
        assert_eq!(threads, [(6, 2)]);
    }
}
