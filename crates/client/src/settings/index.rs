//! What a search of Settings finds. A page is rows of text, so the search reads the pages, not a list of settings kept
//! by hand: a setting is found by what its page says of it, and can neither be missing from the search nor found where
//! its page does not show it.

use super::{Choice, Host, Line, Mark, Section};
use crate::data::score_search_terms;
use crate::machine::Machine;

pub const NONE_FOUND: &str = "No matching settings.";

/// A row the search can list.
pub(super) struct Entry<A> {
    mark: Mark<A>,
    /// The row a setting's page opens at.
    opens: Option<A>,
    name: String,
    /// Where the setting is, or what the section holds.
    said: String,
    /// What finds it besides its name, counting for less.
    words: Vec<String>,
}

pub(super) fn section<A>(section: Section) -> Entry<A> {
    let words = [section.holds()].into_iter().chain(section.words().iter().copied());
    Entry {
        mark: Mark::Section(section),
        opens: None,
        name: section.name().to_owned(),
        said: if section.root(None) == section {
            section.holds().to_owned()
        } else {
            section.root(None).name().to_owned()
        },
        words: words.map(str::to_owned).collect(),
    }
}

/// Search uses only the known roster. Looking up a machine must never connect it or inspect its accounts.
pub(super) fn machines<A: From<Choice>>(hosts: &[Host], entries: &mut Vec<Entry<A>>) {
    for host in hosts {
        let machine = host.machine;
        let here = machine == Machine::HERE;
        let root = if here { Section::Local } else { Section::Remote };
        let mut add = |act: Choice, name: &str, said: &str, words: &[&str]| {
            let mut words: Vec<String> = words.iter().copied().map(str::to_owned).collect();
            words.push(format!("{} {name}", host.name));
            words.push(format!("{name} {}", host.name));
            entries.push(Entry {
                mark: Mark::Setting(root, act.into()),
                opens: None,
                name: name.into(),
                said: said.into(),
                words,
            });
        };
        if !host.runs_no_work {
            add(Choice::Proxies(machine), "Proxies", &host.name, &["proxy", "proxy connections"]);
        }
        if here {
            continue;
        }
        add(Choice::Remote(machine), &host.name, root.name(), &[]);
        for &section in
            super::AGENTS.iter().filter(|_| !host.runs_no_work).chain([&Section::Configuration]).chain(super::SYSTEM)
        {
            add(Choice::On(machine, section), section.name(), &host.name, section.words());
        }
    }
}

/// A dropdown keeps its first mark as the search identity. It opens on whichever value is now selected.
pub(super) fn settings<A: Copy>(section: Section, page: &[Line<A>]) -> Vec<Entry<A>> {
    let mut group = None;
    let root = section.root(None);
    let mut place = section.name().to_owned();
    if section != root {
        place = format!("{} · {place}", root.name());
    }
    page.iter()
        .filter_map(|line| {
            let (first, opens, name, mut words) = match line {
                Line::Heading(text) => {
                    group = Some(text.clone());
                    return None;
                }
                Line::Select { name, options, in_force, source, .. } => {
                    let act = |at: usize| match options.get(at)?.0 {
                        Mark::Act(act) => Some(act),
                        _ => None,
                    };
                    let first = act(0)?;
                    let words = source.iter().chain(options.iter().map(|(_, label)| label)).cloned().collect();
                    (first, in_force.and_then(act).unwrap_or(first), name, words)
                }
                Line::Switch { mark: Mark::Act(act), other: Mark::Act(other), name, on, source } => {
                    let words = source.iter().cloned().chain(["On".into(), "Off".into()]).collect();
                    (if *on { *act } else { *other }, *act, name, words)
                }
                Line::Choice { mark: Mark::Act(act), name, said, .. } => (*act, *act, name, vec![said.clone()]),
                _ => return None,
            };
            words.extend(group.iter().cloned());
            Some(Entry {
                mark: Mark::Setting(section, first),
                opens: Some(opens),
                name: name.clone(),
                said: place.clone(),
                words,
            })
        })
        .collect()
}

/// The row `page` opens at for a setting found on it.
pub(super) fn opens_at<A: Copy + Eq>(found: Mark<A>, page: &[Line<A>]) -> Option<A> {
    let Mark::Setting(section, _) = found else { return None };
    settings(section, page).into_iter().find(|entry| entry.mark == found)?.opens
}

/// The rows of what `query` finds, best first. `query` is folded as [`crate::data::fold_search_query`] folds it.
pub(super) fn found<A: Copy + Eq>(query: &str, entries: &[Entry<A>]) -> Vec<Line<A>> {
    let matching = |typos: bool| {
        let scored = entries.iter().filter_map(|entry| {
            let terms: Vec<&str> =
                [entry.name.as_str()].into_iter().chain(entry.words.iter().map(String::as_str)).collect();
            Some((entry, score_search_terms(query, &terms, typos)?))
        });
        scored.collect::<Vec<_>>()
    };
    let mut matched = matching(false);
    // As in the palette, a typo is noise beside a match at a word's start.
    if !matched.iter().any(|(_, score)| score.strong) {
        matched = matching(true);
    }
    // A section found only by its words gives way to a setting found on its own page, which is the thing itself.
    let exact: Vec<Section> = (matched.iter())
        .filter_map(|(entry, _)| match entry.mark {
            Mark::Setting(section, _) => Some(section),
            _ => None,
        })
        .collect();
    matched.retain(|(entry, score)| {
        !matches!(entry.mark, Mark::Section(section) if score.ranges.is_empty() && exact.contains(&section))
    });
    matched.sort_by(|(_, one), (_, other)| other.quality.total_cmp(&one.quality));
    let row = |(entry, _): (&Entry<A>, _)| Line::Choice {
        mark: entry.mark,
        name: entry.name.clone(),
        said: entry.said.clone(),
        chosen: false,
    };
    matched.into_iter().map(row).collect()
}
