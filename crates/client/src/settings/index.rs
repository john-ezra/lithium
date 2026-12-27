//! What a search of Settings finds. A page is rows of text, so the search reads the pages, not a list of settings kept
//! by hand: a setting is found by what its page says of it, and can neither be missing from the search nor found where
//! its page does not show it.

use super::{Line, Mark, Section};
use crate::data::score_search_terms;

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
        said: section.holds().to_owned(),
        words: words.map(str::to_owned).collect(),
    }
}

/// The settings of a section's page, each marked by the first of its rows or values, which stays as its value changes.
pub(super) fn settings<A: Copy>(section: Section, page: &[Line<A>]) -> Vec<Entry<A>> {
    Line::blocks(page).flat_map(|block| of_block(section, block)).collect()
}

fn of_block<A: Copy>(section: Section, block: &[Line<A>]) -> Vec<Entry<A>> {
    let entry = |first: A, opens: A, name: &str, said: String, words: Vec<String>| Entry {
        mark: Mark::Setting(section, first),
        opens: Some(opens),
        name: name.to_owned(),
        said,
        words,
    };
    match block.first() {
        // Its values are a row of buttons, which find it. It is marked by the first of them and opens at the one in
        // force.
        Some(Line::Setting { name, source }) => {
            let values = block.iter().find_map(|line| match line {
                Line::Buttons { buttons, in_force, .. } => Some((buttons, *in_force)),
                _ => None,
            });
            let Some((buttons, in_force)) = values else { return Vec::new() };
            let act = |at: usize| match buttons.get(at)?.0 {
                Mark::Act(act) => Some(act),
                _ => None,
            };
            let Some(first) = act(0) else { return Vec::new() };
            let opens = in_force.and_then(act).unwrap_or(first);
            let words = source.iter().chain(buttons.iter().map(|(_, label)| label)).cloned().collect();
            vec![entry(first, opens, name, section.name().to_owned(), words)]
        }
        // Each row is a setting of its own, of whatever the heading names.
        first => {
            let group = match first {
                Some(Line::Heading(group)) => Some(group),
                _ => None,
            };
            let place = match group {
                Some(group) => format!("{} · {group}", section.name()),
                None => section.name().to_owned(),
            };
            let rows = block.iter().filter_map(|line| match line {
                Line::Choice { mark: Mark::Act(act), name, said, .. } => Some((*act, name, said)),
                _ => None,
            });
            rows.map(|(act, name, said)| {
                entry(act, act, name, place.clone(), group.into_iter().chain([said]).cloned().collect())
            })
            .collect()
        }
    }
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
