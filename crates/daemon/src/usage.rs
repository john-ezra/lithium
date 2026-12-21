//! What threads' agents used, as their providers count it while Lithium runs them. No transcript a provider keeps is
//! read, so nothing used outside Lithium is counted.
//!
//! A thread's file keeps each count, and the prices are put to them as they are read, so that a later release's prices
//! correct what an earlier one showed. A deleted thread's counts outlive it in totals by the hour, which say nothing
//! of the thread.

pub(crate) mod prices;

use lithium_protocol::{Cost, ModelUsage, PeriodThreads, PeriodUsage, Tokens, UsageReport};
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

impl Slot {
    /// Where the provider said what it costs, the list says only how that divides. `None` where neither has a price.
    fn cost(&self, sum: &Sum) -> Option<Cost> {
        let listed = prices::cost(&self.model, self.speed, self.above, &sum.tokens, sum.hour_writes);
        if !self.told {
            return listed;
        }
        let Some(listed) = listed.filter(|listed| listed.total() > 0) else {
            return Some(Cost { unsplit: sum.cost, ..listed.unwrap_or_default() });
        };
        let part =
            |listed_part: u64| (u128::from(listed_part) * u128::from(sum.cost) / u128::from(listed.total())) as u64;
        let (input, cache_read) = (part(listed.input), part(listed.cache_read));
        let cache_write = part(listed.cache_write);
        // What rounding down left is in the output, so that the parts come to what the provider said.
        Some(Cost { input, cache_read, cache_write, output: sum.cost - input - cache_read - cache_write, ..listed })
    }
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
            let more = slot.cost(sum).map(|cost| cost.total());
            *cost = cost.map_or(more, |held| Some(held + more.unwrap_or(0)));
        }
        let said = |(model, (tokens, cost)): (&str, _)| ModelUsage { model: model.to_owned(), tokens, cost };
        let mut models: Vec<_> = models.into_iter().map(said).collect();
        models.sort_by_key(|used| Reverse((used.cost, used.tokens.total())));
        models
    }
}

/// Adds up what threads used by the period, the provider, and the model.
pub(crate) struct Reporting {
    /// Without a requested calendar the period is the UTC hour itself, for the shared catalogue.
    starts: Option<Vec<u64>>,
    used: BTreeMap<(usize, String, String), (Tokens, Option<Cost>)>,
    threads: BTreeMap<(usize, String), u64>,
}

impl Reporting {
    /// As [`lithium_protocol::request::Usage`] gives them.
    pub(crate) fn new(starts: Vec<u64>) -> Self {
        Self { starts: Some(starts), used: BTreeMap::new(), threads: BTreeMap::new() }
    }

    pub(crate) fn hourly() -> Self {
        Self { starts: None, used: BTreeMap::new(), threads: BTreeMap::new() }
    }

    pub(crate) fn from_hours(starts: &[u64], hourly: &UsageReport) -> UsageReport {
        let mut reporting = Self::new(starts.to_vec());
        for hour in &hourly.threads {
            reporting.add_threads(hour.period as u64, &hour.provider, hour.threads);
        }
        for hour in &hourly.used {
            if let Some(period) = reporting.period(hour.period as u64) {
                reporting.add_model(period, &hour.provider, &hour.model, hour.tokens, hour.cost);
            }
        }
        reporting.report()
    }

    /// `None` before the first.
    fn period(&self, hour: u64) -> Option<usize> {
        let Some(starts) = &self.starts else { return usize::try_from(hour).ok() };
        starts.partition_point(|start| *start <= hour.saturating_mul(HOUR)).checked_sub(1)
    }

    pub(crate) fn add(&mut self, thread: &Usage) {
        let Some((last, _)) = thread.0.last_key_value() else { return };
        self.add_threads(last.hour, &last.provider, 1);
        for (slot, sum) in &thread.0 {
            self.add_sum(slot, sum);
        }
    }

    /// Those in the file [`keep`] writes. Blocks on the disk.
    pub(crate) fn add_deleted(&mut self, path: &Path) -> io::Result<()> {
        let kept = Kept::read(path)?;
        for KeptThreads { hour, provider, threads } in kept.threads {
            self.add_threads(hour, &provider, threads);
        }
        for KeptUse { slot, sum } in kept.used {
            self.add_sum(&slot, &sum);
        }
        Ok(())
    }

    fn add_threads(&mut self, last_used: u64, provider: &str, threads: u64) {
        if let Some(period) = self.period(last_used) {
            *self.threads.entry((period, provider.to_owned())).or_default() += threads;
        }
    }

    fn add_sum(&mut self, slot: &Slot, sum: &Sum) {
        let Some(period) = self.period(slot.hour) else { return };
        self.add_model(period, &slot.provider, &slot.model, sum.tokens, slot.cost(sum));
    }

    fn add_model(&mut self, period: usize, provider: &str, model: &str, count: Tokens, price: Option<Cost>) {
        let of = (period, provider.to_owned(), model.to_owned());
        let (tokens, cost) = self.used.entry(of).or_insert((Tokens::NONE, None));
        *tokens += count;
        if let Some(more) = price {
            *cost.get_or_insert_default() += more;
        }
    }

    pub(crate) fn report(self) -> UsageReport {
        let said = |((period, provider, model), (tokens, cost))| PeriodUsage { period, provider, model, tokens, cost };
        let last_used = |((period, provider), threads)| PeriodThreads { period, provider, threads };
        UsageReport {
            used: self.used.into_iter().map(said).collect(),
            threads: self.threads.into_iter().map(last_used).collect(),
            cached: Vec::new(),
        }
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

impl Kept {
    fn read(path: &Path) -> io::Result<Self> {
        let kept = match fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<Self>(&bytes)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Self { version: VERSION, used: Vec::new(), threads: Vec::new() }
            }
            Err(error) => return Err(error),
        };
        match kept.version {
            VERSION => Ok(kept),
            _ => Err(io::Error::other("it was written by another version of lithiumd")),
        }
    }
}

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
    let mut kept = Kept::read(path)?;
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

    /// At each hour, and at what cost where the provider says one.
    fn used(store: &Store, counts: [(u64, u64, Option<u64>); 2]) -> ThreadId {
        let stored = store.create("codex_work", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
        for (hour, tokens, cost) in counts {
            let counts = vec![Count { cost, ..Count::of("gpt-6.2-sol", of(tokens)) }];
            assert!(stored.journal.used(&Used { at: hour * HOUR + 1, provider: "codex".to_owned(), counts }));
        }
        stored.thread.id
    }

    /// Of each period the tokens, and what the provider said they cost.
    fn reported(reporting: Reporting) -> (Vec<(usize, u64)>, Option<u64>) {
        let report = reporting.report();
        assert!(report.used.iter().all(|used| used.provider == "codex"));
        let told = report.used.last().and_then(|used| used.cost).map(|cost| cost.total());
        (report.used.iter().map(|used| (used.period, used.tokens.total())).collect(), told)
    }

    #[tokio::test]
    async fn what_threads_used_adds_up_the_same_by_period_before_they_are_deleted_and_after() {
        let directory = TestDirectory::new();
        let store = started(&directory);
        let told = Some(1_000_003);
        let threads = [used(&store, [(4, 7, None), (5, 100, None)]), used(&store, [(6, 1, told), (8, 2, told)])];
        store.close();
        drop(store);
        // Hour 4 is before the first period, and hours 6 and 8 are in the second.
        let starts = vec![5 * HOUR, 6 * HOUR];

        let store = started(&directory);
        let mut before = Reporting::new(starts.clone());
        for thread in threads {
            let mut stored = store.resume(store.load(thread).unwrap());
            before.add(&stored.usage);
            assert_eq!(stored.thread.usage, stored.usage.by_model());
            store.delete(thread, &stored.journal, &mut stored.usage).unwrap();
        }
        let mut after = Reporting::new(starts);
        store.add_deleted_usage(&mut after).unwrap();

        let last_used = [0, 1].map(|period| ((period, "codex".to_owned()), 1));
        assert_eq!((&before.threads, &after.threads), (&last_used.clone().into(), &last_used.into()));
        let expected = (vec![(0, 100), (1, 3)], Some(2 * 1_000_003));
        assert_eq!((reported(before), reported(after)), (expected.clone(), expected));
    }
}
