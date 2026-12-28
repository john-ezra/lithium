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
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::path::{Path, PathBuf};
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
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Slot {
    /// Counted from the Unix epoch.
    hour: u64,
    provider: String,
    model: String,
    speed: Speed,
    /// The prompt length past which the list had the model cost more, where the requests were longer.
    above: u64,
    /// The provider said what it cost.
    told: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sum {
    tokens: Tokens,
    hour_writes: u64,
    /// As the provider said it, and 0 where it did not.
    cost: u64,
}

impl Slot {
    fn min_for_hour(hour: u64) -> Self {
        Self { hour, provider: String::new(), model: String::new(), speed: Speed::Standard, above: 0, told: false }
    }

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

type ModelTotals = BTreeMap<String, (Tokens, Option<Cost>)>;
type ProviderModels = BTreeMap<String, ModelTotals>;

/// Adds up what threads used by the period, the provider, and the model.
pub(crate) struct Reporting {
    /// Without a requested calendar the period is the UTC hour itself, for the shared catalogue.
    starts: Option<Vec<u64>>,
    used: BTreeMap<usize, ProviderModels>,
    threads: BTreeMap<usize, BTreeMap<String, u64>>,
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

    fn add_threads(&mut self, last_used: u64, provider: &str, threads: u64) {
        let Some(period) = self.period(last_used) else { return };
        let providers = self.threads.entry(period).or_default();
        match providers.get_mut(provider) {
            Some(held) => *held += threads,
            None => {
                providers.insert(provider.to_owned(), threads);
            }
        }
    }

    fn add_sum(&mut self, slot: &Slot, sum: &Sum) {
        let Some(period) = self.period(slot.hour) else { return };
        self.add_model(period, &slot.provider, &slot.model, sum.tokens, slot.cost(sum));
    }

    fn add_model(&mut self, period: usize, provider: &str, model: &str, count: Tokens, price: Option<Cost>) {
        let providers = self.used.entry(period).or_default();
        add_model_in(providers, provider, model, count, price);
    }

    fn first_hour(&self) -> u64 {
        self.starts.as_deref().and_then(|starts| starts.first()).map_or(0, |first| *first / HOUR)
    }

    pub(crate) fn report(self) -> UsageReport {
        let used = self
            .used
            .into_iter()
            .flat_map(|(period, providers)| {
                providers.into_iter().flat_map(move |(provider, models)| {
                    models.into_iter().map(move |(model, (tokens, cost))| PeriodUsage {
                        period,
                        provider: provider.clone(),
                        model,
                        tokens,
                        cost,
                    })
                })
            })
            .collect();
        let threads = self
            .threads
            .into_iter()
            .flat_map(|(period, providers)| {
                providers.into_iter().map(move |(provider, threads)| PeriodThreads { period, provider, threads })
            })
            .collect();
        UsageReport { used, threads, cached: Vec::new() }
    }
}

/// Cached totals of deleted threads in `usage.json`, lazily loaded on first read or deletion.
pub(crate) struct DeletedUsage {
    path: PathBuf,
    removals: u64,
    loaded: Option<LoadedDeleted>,
}

struct HourlyModel {
    provider: String,
    model: String,
    tokens: Tokens,
    cost: Option<Cost>,
}

struct LoadedDeleted {
    usage: Usage,
    threads: BTreeMap<(u64, String), u64>,
    /// Pre-priced hourly rollup grouped by UTC hour. Recomputed only for hours touched by a new deletion.
    hourly: BTreeMap<u64, Vec<HourlyModel>>,
}

impl LoadedDeleted {
    fn from_kept(kept: Kept) -> Self {
        let mut usage = Usage::default();
        for used in kept.used {
            let (slot, sum) = used.into_parts();
            usage.sum(slot, sum);
        }
        let mut threads = BTreeMap::new();
        for KeptThreads { hour, provider, threads: count } in kept.threads {
            *threads.entry((hour, provider)).or_default() += count;
        }
        let mut hourly: BTreeMap<u64, Vec<HourlyModel>> = BTreeMap::new();
        // `usage.0` is ordered by `(hour, provider, model, ...)`, so slots for one hour and model are adjacent.
        for (slot, sum) in &usage.0 {
            push_hourly(hourly.entry(slot.hour).or_default(), slot, sum);
        }
        Self { usage, threads, hourly }
    }

    fn recompute_hour(&mut self, hour: u64) {
        let upper = match hour.checked_add(1) {
            Some(next) => Bound::Excluded(Slot::min_for_hour(next)),
            None => Bound::Unbounded,
        };
        let mut models = Vec::new();
        for (slot, sum) in self.usage.0.range((Bound::Included(Slot::min_for_hour(hour)), upper)) {
            push_hourly(&mut models, slot, sum);
        }
        if models.is_empty() {
            self.hourly.remove(&hour);
        } else {
            self.hourly.insert(hour, models);
        }
    }
}

fn push_hourly(models: &mut Vec<HourlyModel>, slot: &Slot, sum: &Sum) {
    let price = slot.cost(sum);
    if let Some(last) = models.last_mut().filter(|last| last.provider == slot.provider && last.model == slot.model) {
        last.tokens += sum.tokens;
        if let Some(more) = price {
            *last.cost.get_or_insert_default() += more;
        }
        return;
    }
    models.push(HourlyModel {
        provider: slot.provider.clone(),
        model: slot.model.clone(),
        tokens: sum.tokens,
        cost: price,
    });
}

fn add_model_in(providers: &mut ProviderModels, provider: &str, model: &str, count: Tokens, price: Option<Cost>) {
    let models = match providers.get_mut(provider) {
        Some(models) => models,
        None => providers.entry(provider.to_owned()).or_default(),
    };
    let (tokens, cost) = match models.get_mut(model) {
        Some(entry) => entry,
        None => models.entry(model.to_owned()).or_insert((Tokens::NONE, None)),
    };
    *tokens += count;
    if let Some(more) = price {
        *cost.get_or_insert_default() += more;
    }
}

impl DeletedUsage {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path, removals: 0, loaded: None }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn removals(&self) -> u64 {
        self.removals
    }

    pub(crate) fn note_removal(&mut self) {
        self.removals += 1;
    }

    fn load(&mut self) -> io::Result<&mut LoadedDeleted> {
        if self.loaded.is_none() {
            let kept = Kept::read(&self.path)?;
            self.loaded = Some(LoadedDeleted::from_kept(kept));
        }
        Ok(self.loaded.as_mut().expect("loaded above"))
    }

    /// Blocks on the disk on first load; serves from the pre-priced hourly cache thereafter.
    pub(crate) fn add_to(&mut self, reporting: &mut Reporting) -> io::Result<()> {
        let loaded = self.load()?;
        let first_hour = reporting.first_hour();
        for ((hour, provider), &threads) in loaded.threads.range((first_hour, String::new())..) {
            reporting.add_threads(*hour, provider, threads);
        }
        for (&hour, models) in loaded.hourly.range(first_hour..) {
            let Some(period) = reporting.period(hour) else { continue };
            let providers = reporting.used.entry(period).or_default();
            for model in models {
                add_model_in(providers, &model.provider, &model.model, model.tokens, model.cost);
            }
        }
        Ok(())
    }

    /// Adds a deleted thread's to the totals in the file. The error leaves the file as it was. Blocks on the disk.
    pub(crate) fn keep(&mut self, of: Usage) -> io::Result<()> {
        let Some((last, _)) = of.0.last_key_value() else { return Ok(()) };
        let (hour, provider) = (last.hour, last.provider.clone());
        let touched: BTreeSet<u64> = of.0.keys().map(|slot| slot.hour).collect();
        let loaded = self.load()?;
        for (slot, sum) in of.0 {
            loaded.usage.sum(slot, sum);
        }
        *loaded.threads.entry((hour, provider)).or_default() += 1;
        let used: Vec<KeptUseRef<'_>> = loaded.usage.0.iter().map(|(slot, sum)| KeptUseRef::of(slot, *sum)).collect();
        let threads: Vec<KeptThreadsRef<'_>> = loaded
            .threads
            .iter()
            .map(|((hour, provider), &threads)| KeptThreadsRef { hour: *hour, provider, threads })
            .collect();
        let serialized = serde_json::to_vec(&KeptRef { version: VERSION, used, threads });
        let written = serialized.map_err(io::Error::from).and_then(|bytes| crate::store::replace(&self.path, &bytes));
        if let Err(error) = written {
            // The file on disk is unchanged, so drop the mutated in-memory view to stay consistent with it.
            self.loaded = None;
            return Err(error);
        }
        if let Some(loaded) = self.loaded.as_mut() {
            for hour in touched {
                loaded.recompute_hour(hour);
            }
        }
        Ok(())
    }
}

/// What every deleted thread used, by the hour and the model, and how many threads they were. Nothing in it says which
/// thread any of it was, and nothing finer than the hour.
#[derive(Deserialize)]
struct Kept {
    version: u32,
    used: Vec<KeptUse>,
    threads: Vec<KeptThreads>,
}

#[derive(Serialize)]
struct KeptRef<'a> {
    version: u32,
    used: Vec<KeptUseRef<'a>>,
    threads: Vec<KeptThreadsRef<'a>>,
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

/// Explicit flat layout matching the historical `#[serde(flatten)]` JSON of `Slot` and `Sum` byte for byte.
#[derive(Deserialize)]
struct KeptUse {
    hour: u64,
    provider: String,
    model: String,
    #[serde(default)]
    speed: Speed,
    #[serde(default)]
    above: u64,
    #[serde(default)]
    told: bool,
    tokens: Tokens,
    #[serde(default)]
    hour_writes: u64,
    #[serde(default)]
    cost: u64,
}

impl KeptUse {
    fn into_parts(self) -> (Slot, Sum) {
        let Self { hour, provider, model, speed, above, told, tokens, hour_writes, cost } = self;
        (Slot { hour, provider, model, speed, above, told }, Sum { tokens, hour_writes, cost })
    }
}

#[derive(Serialize)]
struct KeptUseRef<'a> {
    hour: u64,
    provider: &'a str,
    model: &'a str,
    #[serde(skip_serializing_if = "Speed::is_standard")]
    speed: Speed,
    #[serde(skip_serializing_if = "is_zero")]
    above: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    told: bool,
    tokens: Tokens,
    #[serde(skip_serializing_if = "is_zero")]
    hour_writes: u64,
    #[serde(skip_serializing_if = "is_zero")]
    cost: u64,
}

impl<'a> KeptUseRef<'a> {
    fn of(slot: &'a Slot, sum: Sum) -> Self {
        Self {
            hour: slot.hour,
            provider: &slot.provider,
            model: &slot.model,
            speed: slot.speed,
            above: slot.above,
            told: slot.told,
            tokens: sum.tokens,
            hour_writes: sum.hour_writes,
            cost: sum.cost,
        }
    }
}

/// Each thread counts once, in the last hour it was used in, so that those used since any hour are the sum from there.
#[derive(Deserialize)]
struct KeptThreads {
    hour: u64,
    provider: String,
    threads: u64,
}

#[derive(Serialize)]
struct KeptThreadsRef<'a> {
    hour: u64,
    provider: &'a str,
    threads: u64,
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

        let last_used: BTreeMap<usize, BTreeMap<String, u64>> =
            [0, 1].map(|period| (period, BTreeMap::from([("codex".to_owned(), 1)]))).into();
        assert_eq!((&before.threads, &after.threads), (&last_used, &last_used));
        let expected = (vec![(0, 100), (1, 3)], Some(2 * 1_000_003));
        assert_eq!((reported(before), reported(after)), (expected.clone(), expected));
    }

    #[tokio::test]
    async fn cached_deleted_usage_matches_fresh_read_after_merging_told_costs_in_the_same_hour() {
        let directory = TestDirectory::new();
        let store = started(&directory);
        // Two threads with equal 50/50 listed weights and cost=1 each: separately each rounds input to 0 (sum 0/2),
        // while merged (cost=2) splits cleanly to 1/1.
        let make = |input: u64, output: u64, cost: u64| {
            let stored = store.create("codex_work", "/", &Origin::default(), SendId::new().unwrap()).unwrap();
            let tokens = Tokens { input, output, ..Tokens::NONE };
            let counts = vec![Count { cost: Some(cost), ..Count::of("gpt-6.2-sol", tokens) }];
            assert!(stored.journal.used(&Used { at: 6 * HOUR + 1, provider: "codex".to_owned(), counts }));
            stored.thread.id
        };
        let (first, second) = (make(5, 1, 1), make(5, 1, 1));
        store.close();
        drop(store);

        let store = started(&directory);
        let mut first_stored = store.resume(store.load(first).unwrap());
        let mut second_stored = store.resume(store.load(second).unwrap());
        let mut separate = Reporting::hourly();
        separate.add(&first_stored.usage);
        separate.add(&second_stored.usage);
        let separate = separate.report();

        store.delete(first, &first_stored.journal, &mut first_stored.usage).unwrap();
        // Warm the cache before deleting the second thread into the same hour.
        let mut warm = Reporting::hourly();
        store.add_deleted_usage(&mut warm).unwrap();
        store.delete(second, &second_stored.journal, &mut second_stored.usage).unwrap();

        let mut cached = Reporting::hourly();
        store.add_deleted_usage(&mut cached).unwrap();
        let cached = cached.report();
        store.close();
        drop(store);

        let store = started(&directory);
        let mut fresh = Reporting::hourly();
        store.add_deleted_usage(&mut fresh).unwrap();
        let fresh = fresh.report();
        store.close();

        assert_ne!(cached, separate, "inputs must distinguish merged rounding from naive additive rounding");
        assert_eq!(cached, fresh);
    }
}
