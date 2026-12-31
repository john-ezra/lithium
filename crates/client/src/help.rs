//! The two apps browse the same guide. Search leads back to the paragraph that matched, and the
//! few actions on the introductory pages run after the app has restored the original view.

mod topics;

use crate::data::{fold_search_query, score_search_terms};
use crate::keys::{Command, Keys};
use topics::TOPICS;

/// The getting started guide's place on the website, as the apps name it to someone new: written here alone.
macro_rules! getting_started_at {
    () => {
        "lithium.space/docs"
    };
}
pub(crate) use getting_started_at;

/// The address [`Command::GettingStarted`] opens in the browser.
pub const GETTING_STARTED: &str = concat!("https://", getting_started_at!());

pub const SEARCH_ASKS: &str = "Search help...";
pub const NONE_FOUND: &str = "No matching topics.";

#[derive(Debug)]
pub struct Page {
    pub title: &'static str,
    pub rows: &'static [Row],
}

#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub title: &'static str,
    pub body: &'static str,
    command: Option<Command>,
    opens: bool,
}

impl Row {
    const fn new(title: &'static str, body: &'static str, command: Option<Command>) -> Self {
        Self { title, body, command, opens: false }
    }

    const fn opens(title: &'static str, body: &'static str, command: Command) -> Self {
        Self { title, body, command: Some(command), opens: true }
    }

    pub fn key(self, keys: &Keys) -> Option<String> {
        let command = self.command?;
        // Help describes the feature in general. Only the full key guide has room for conditional rules.
        keys.bounds(command, |_| true).into_iter().find(|key| key.when.is_none()).map(|key| key.key)
    }

    pub fn action(self) -> Option<Command> {
        self.command.filter(|_| self.opens)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Item {
    pub title: &'static str,
    pub topic: Option<&'static str>,
    page: &'static Page,
    row: usize,
}

fn topics() -> impl Iterator<Item = Item> {
    TOPICS.iter().map(|page| Item { title: page.title, topic: None, page, row: 0 })
}

fn found(query: &str, keys: &Keys) -> Vec<Item> {
    let mut entries = Vec::new();
    let mut exact = Vec::new();
    for topic in topics() {
        entries.push((topic, "", String::new()));
        for (row, text) in topic.page.rows.iter().enumerate() {
            let item = Item { title: text.title, topic: Some(topic.title), row, ..topic };
            let key = text.key(keys).unwrap_or_default();
            if key.eq_ignore_ascii_case(query) {
                exact.push(item);
            }
            entries.push((item, text.body, key));
        }
    }
    // A complete shortcut is one sequence. Its individual letters can match almost any paragraph.
    if !exact.is_empty() {
        return exact;
    }
    let matching = |typos| {
        entries
            .iter()
            .filter_map(|(item, body, key)| {
                score_search_terms(query, &[item.title, body, key], typos).map(|score| (*item, score))
            })
            .collect::<Vec<_>>()
    };
    let mut matches = matching(false);
    if !matches.iter().any(|(_, score)| score.strong) {
        matches = matching(true);
    }
    matches.sort_by(|(_, a), (_, b)| b.quality.total_cmp(&a.quality));
    matches.into_iter().map(|(item, _)| item).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Back {
    Sidebar,
    Clear,
    Close,
}

#[derive(Debug)]
pub struct Help {
    items: Vec<Item>,
    searching: bool,
    selected: usize,
    inside: Option<usize>,
}

impl Default for Help {
    fn default() -> Self {
        Self { items: topics().collect(), searching: false, selected: 0, inside: None }
    }
}

impl Help {
    pub fn typed(&mut self, text: &str, keys: &Keys) {
        let query = fold_search_query(text);
        *self = if query.is_empty() {
            Self::default()
        } else {
            Self { items: found(&query, keys), searching: true, selected: 0, inside: None }
        };
    }

    pub fn searching(&self) -> bool {
        self.searching
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn inside(&self) -> bool {
        self.inside.is_some()
    }

    pub fn page(&self) -> Option<&'static Page> {
        self.items.get(self.selected).map(|item| item.page)
    }

    pub fn row(&self) -> usize {
        self.inside.unwrap_or_else(|| self.items.get(self.selected).map_or(0, |item| item.row))
    }

    pub fn step(&mut self, by: isize) {
        let Some(page) = self.page() else { return };
        if let Some(row) = &mut self.inside {
            *row = row.saturating_add_signed(by).min(page.rows.len() - 1);
        } else {
            self.selected = self.selected.saturating_add_signed(by).min(self.items.len() - 1);
        }
    }

    pub fn choose(&mut self, index: usize) {
        if let Some(item) = self.items.get(index) {
            self.selected = index;
            self.inside = Some(item.row);
        }
    }

    pub fn select_row(&mut self, index: usize) {
        if self.page().is_some_and(|page| index < page.rows.len()) {
            self.inside = Some(index);
        }
    }

    pub fn enter(&mut self) -> Option<Command> {
        if let Some(row) = self.inside {
            return self.page()?.rows[row].action();
        }
        self.choose(self.selected);
        None
    }

    pub fn back(&mut self) -> Back {
        if self.inside.take().is_some() {
            Back::Sidebar
        } else if self.searching {
            *self = Self::default();
            Back::Clear
        } else {
            Back::Close
        }
    }
}
