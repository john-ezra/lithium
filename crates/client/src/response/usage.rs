//! Replies to [`crate::commands::usage`].

use lithium_protocol::UsageReport;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub enum UsageResponse {
    Reported(UsageReport),
}

/// One contribution per owner. A direct reply supersedes its cached copy in either arrival order.
#[derive(Default)]
pub struct GroupUsage {
    reports: BTreeMap<Option<String>, (UsageReport, Option<u64>)>,
    missing: BTreeMap<Option<String>, String>,
}

impl GroupUsage {
    pub fn received(&mut self, owner: Option<String>, mut report: UsageReport) {
        for cached in std::mem::take(&mut report.cached) {
            let key = Some(cached.machine);
            if let Some(confirmed) = cached.confirmed {
                let report = UsageReport { used: cached.used, threads: cached.threads, cached: Vec::new() };
                self.reports.entry(key).or_insert((report, Some(confirmed)));
            } else {
                self.missing.entry(key).or_insert_with(|| "no figures have been confirmed".into());
            }
        }
        self.reports.insert(owner, (report, None));
    }

    pub fn failed(&mut self, owner: Option<String>, reason: String) {
        self.missing.insert(owner, reason);
    }

    pub fn reports(&self) -> impl Clone + ExactSizeIterator<Item = &UsageReport> {
        self.reports.values().map(|(report, _)| report)
    }

    pub fn cached(&self) -> impl Iterator<Item = (&str, u64)> {
        self.reports.iter().filter_map(|(owner, (_, confirmed))| Some((owner.as_deref()?, (*confirmed)?)))
    }

    pub fn missing(&self) -> impl Iterator<Item = (Option<&str>, &str)> {
        self.missing
            .iter()
            .filter(|(name, _)| !self.reports.contains_key(*name))
            .map(|(name, reason)| (name.as_deref(), reason.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_protocol::{CachedUsage, PeriodThreads};

    #[test]
    fn a_connected_owners_fresher_count_replaces_its_cached_contribution_in_either_order() {
        let count = |threads| PeriodThreads { period: 0, provider: "test".into(), threads };
        let cached = CachedUsage { machine: "desk".into(), confirmed: Some(3), used: vec![], threads: vec![count(10)] };
        let here = UsageReport { threads: vec![count(1)], cached: vec![cached], ..UsageReport::default() };
        let live = UsageReport { threads: vec![count(100)], ..UsageReport::default() };
        let desk = Some("desk".to_owned());
        for local_first in [false, true] {
            let mut group = GroupUsage::default();
            let total = |group: &GroupUsage| {
                group.reports().flat_map(|report| &report.threads).map(|row| row.threads).sum::<u64>()
            };
            if local_first {
                group.received(None, here.clone());
                assert_eq!(total(&group), 11);
                group.received(desk.clone(), live.clone());
            } else {
                group.received(desk.clone(), live.clone());
                group.received(None, here.clone());
            }
            assert_eq!(total(&group), 101);
        }
    }
}
