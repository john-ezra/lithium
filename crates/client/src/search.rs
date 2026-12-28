//! Search and the keys view, the palette's two kinds. Search lists what matches what is typed: the commands, each with
//! what it acts on, its key, its slash command and, where it cannot run, why; the pages of Settings; the projects; the
//! threads and the messages the daemon finds; each group ranked by how well it matched, and the groups by their best.
//! The keys view lists the keys of where it was asked for, then every command's. [`Palette`] holds either as it stands,
//! and moves the choice through what it lists; an app draws it, asks the daemon for threads and messages that match
//! once typing pauses, and hands back the answer. Nothing here names a toolkit.

mod keys;
mod why;

pub use keys::{Here, KeyEntry, KeySection, KeysOrigin, UNASSIGNED, capitalized};
pub use why::{Standing, acts_on_page, unavailable};

use crate::data::{
    FoundMessage, FoundThread, Head, Hint as Found, HintField, ItemId, MarkedSpan, ThreadSummary, WHOLE_WORD,
    fold_search_query, match_class, score_search_terms, score_thread,
};
use crate::group::{GroupKey, PickableProject};
use crate::keys::{Command, Hint, Keys, entry_of};
use crate::link::DROPPED;
use crate::machine::{Machine, ProjectAt, ThreadAt};
use crate::models::provider_name;
use crate::thread_list::branch_named;
use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::Duration;

/// How long typing pauses before search asks the daemon.
pub const PAUSE: Duration = Duration::from_millis(120);

const RECENT: usize = 12;
const THREAD_LIMIT: usize = 20;
const SECONDARY_LIMIT: usize = 3;

/// Typed first, it lists the commands alone.
pub const ACTIONS_ONLY: &str = ">";

const SEARCH_ASKS: &str = "Search commands, projects, and threads. Type > for actions.";
const KEYS_ASK: &str = "Search keys...";

const HINTS: &[Hint] = &[Hint::own("enter", "open"), Hint::own("esc", "back"), Hint::own("↑↓", "choose")];
const KEYS_VIEW_HINTS: &[Hint] = &[Hint::own("esc", "back"), Hint::own("↑↓", "move")];

/// What search reads of the projects list, as an app's list holds it.
pub trait Listing {
    /// The machine searched, whose daemon finds threads and messages: the page's.
    fn machine(&self) -> Machine;
    /// A thread of any machine the list knows.
    fn summary(&self, at: ThreadAt) -> Option<&ThreadSummary>;
    /// The threads the list shows, of every machine.
    fn listed(&self) -> Vec<(ThreadAt, &ThreadSummary)>;
    /// The name of the project the folder is, or is a checkout of, as its home has it.
    fn project_title(&self, at: ProjectAt) -> Option<String>;
    /// Every machine's projects, as [`crate::group::pickable`] offers them from [`Listing::machine`].
    fn pickable(&self) -> Vec<PickableProject>;
    /// What the machine is called.
    fn name(&self, machine: Machine) -> String;
    /// Moves whenever what the listing holds changes; `None` when the implementation does not track one.
    fn revision(&self) -> Option<u64> {
        None
    }
}

/// A command as search lists it, as it stands where search was asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offered {
    pub command: Command,
    /// As the part of the app that owns it calls it.
    pub title: &'static str,
    /// The key that runs it from there, as the keys line writes it.
    pub key: Option<String>,
    pub slash: Option<&'static str>,
    /// What it acts on, where that is not plain.
    pub target: Option<String>,
    /// Why it cannot run, as [`unavailable`] says.
    pub unavailable: Option<String>,
}

/// A page of Settings, which search finds by its name and its words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsPage {
    pub name: &'static str,
    pub words: &'static [&'static str],
}

/// One row search lists.
#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    /// Of [`Palette::offered`], by its place.
    Command(usize),
    /// Of the pages search was given, by its place.
    Settings(usize),
    Project(Box<PickableProject>),
    /// With what matched where it was not the title.
    Thread(ThreadAt, Option<Found>),
    Message(FoundMessage),
    /// Of [`Palette::listed_keys`], by its section and its place in it.
    Key(usize, usize),
}

/// What a choice stays known by while what is listed moves around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChoiceKey {
    Command(Command),
    Settings(usize),
    Project(GroupKey),
    Thread(ThreadAt),
    Message(ThreadAt, ItemId),
    Key(usize, usize),
}

/// What comes of choosing a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Chosen {
    Run(Command),
    /// Settings opens on the page, by its place among those search was given.
    Settings(usize),
    Project {
        key: GroupKey,
        at: ProjectAt,
    },
    Open(ThreadAt),
    /// The thread opens, and find shows the words in the message.
    Find {
        thread: ThreadAt,
        item: ItemId,
        find: String,
    },
}

/// A heading and its rows.
pub type Section = (&'static str, Vec<Choice>);

/// `group` is the quality its group ranks by, held down for a match only in keywords or for the thread shown. `strong`
/// is a match at a word's start; `whole` is every word matched whole.
#[derive(Clone, Copy)]
struct Rank {
    quality: f64,
    group: f64,
    strong: bool,
    whole: bool,
}

impl Rank {
    fn order(&self) -> (u8, u8, bool) {
        let class = match_class(self.quality);
        (class.min(2), class, self.whole)
    }
}

type ScoredRows = Vec<(Choice, Rank)>;

fn ranked(mut rows: ScoredRows) -> ScoredRows {
    rows.sort_by(|(_, one), (_, other)| other.order().cmp(&one.order()).then(other.quality.total_cmp(&one.quality)));
    rows
}

/// What the daemon found for a query.
#[derive(Clone, Debug)]
struct Answer {
    /// Folded as [`fold_search_query`] folds it, so results for an unrelated query drop out while the new one runs.
    query: String,
    threads: Vec<FoundThread>,
    messages: Vec<FoundMessage>,
}

#[derive(Clone, Debug)]
enum Kind {
    Search { offered: Vec<Offered>, pages: Vec<SettingsPage>, first: Option<Section> },
    Keys { from: KeysOrigin, listed: Vec<KeySection> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ListKey {
    /// Mode does not read `list` (Keys view or `>` actions-only).
    Unused,
    Stamped(Machine, u64),
    Fingerprinted(Machine, u64),
}

#[derive(Debug)]
struct CachedSections {
    rev: u64,
    list_key: ListKey,
    sections: Vec<Section>,
}

#[derive(Debug, Default)]
struct SectionsCache(RefCell<Option<CachedSections>>);

impl Clone for SectionsCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// Search or the keys view, as it stands.
#[derive(Clone, Debug)]
pub struct Palette {
    kind: Kind,
    typed: String,
    /// The thread the page shows, which search ranks below the others.
    shown: Option<ThreadAt>,
    /// The query, folded, the daemon is asked for and has yet to answer.
    asked: Option<String>,
    answer: Option<Answer>,
    said: Option<String>,
    chosen: Option<ChoiceKey>,
    /// Bumped whenever `kind`, `typed`, or `answer` changes, invalidating `cache`.
    rev: u64,
    cache: SectionsCache,
}

impl Palette {
    /// Search, listing the commands as offered and the pages of Settings where Settings can open.
    pub fn search(offered: Vec<Offered>, pages: Vec<SettingsPage>, shown: Option<ThreadAt>) -> Self {
        Self::of(Kind::Search { offered, pages, first: None }, shown)
    }

    /// Put the current target's actions first only in the unfiltered command list. Text searches keep their ranking.
    pub fn prioritize(&mut self, title: &'static str, commands: impl IntoIterator<Item = Command>) {
        let Kind::Search { offered, first, .. } = &mut self.kind else { return };
        let rows = commands
            .into_iter()
            .filter_map(|command| {
                let at = offered.iter().position(|row| row.command == command && row.unavailable.is_none())?;
                Some(Choice::Command(at))
            })
            .collect::<Vec<_>>();
        *first = (!rows.is_empty()).then_some((title, rows));
        self.rev = self.rev.wrapping_add(1);
    }

    pub fn keys(from: KeysOrigin, bindings: &Keys) -> Self {
        let listed = keys::listed(&from, bindings);
        Self::of(Kind::Keys { from, listed }, None)
    }

    fn of(kind: Kind, shown: Option<ThreadAt>) -> Self {
        Self {
            kind,
            typed: String::new(),
            shown,
            asked: None,
            answer: None,
            said: None,
            chosen: None,
            rev: 0,
            cache: SectionsCache::default(),
        }
    }

    /// The keys view lists anew, so that a key the keybindings file has just rebound is named as it is bound now.
    pub fn relist(&mut self, bindings: &Keys) {
        if let Kind::Keys { from, listed } = &mut self.kind {
            let next = keys::listed(from, bindings);
            if *listed != next {
                *listed = next;
                self.rev = self.rev.wrapping_add(1);
            }
        }
    }

    pub fn is_keys(&self) -> bool {
        matches!(self.kind, Kind::Keys { .. })
    }

    pub fn title(&self) -> &'static str {
        if self.is_keys() { "Keys" } else { "Search" }
    }

    /// What the empty field asks for.
    pub fn asks(&self) -> &'static str {
        if self.is_keys() { KEYS_ASK } else { SEARCH_ASKS }
    }

    pub fn offered(&self) -> &[Offered] {
        match &self.kind {
            Kind::Search { offered, .. } => offered,
            Kind::Keys { .. } => &[],
        }
    }

    pub fn offered_mut(&mut self) -> &mut [Offered] {
        self.rev = self.rev.wrapping_add(1);
        match &mut self.kind {
            Kind::Search { offered, .. } => offered,
            Kind::Keys { .. } => &mut [],
        }
    }

    pub fn listed_keys(&self) -> &[KeySection] {
        match &self.kind {
            Kind::Keys { listed, .. } => listed,
            Kind::Search { .. } => &[],
        }
    }

    pub fn key_entry(&self, section: usize, at: usize) -> Option<&KeyEntry> {
        self.listed_keys().get(section)?.1.get(at)
    }

    pub fn typed_text(&self) -> &str {
        &self.typed
    }

    /// What the field holds changed. The choice goes back to the first row, and what the daemon found stays only
    /// while the text narrows or widens what it answered, so that rows do not blink out at each key. Whatever was
    /// asked and not yet answered is no longer wanted.
    pub fn typed(&mut self, text: &str) {
        text.clone_into(&mut self.typed);
        self.said = None;
        self.chosen = None;
        self.asked = None;
        let current = self.query();
        let related = |kept: &str| current.starts_with(kept) || kept.starts_with(&current);
        if current.is_empty() || self.answer.as_ref().is_some_and(|answer| !related(&answer.query)) {
            self.answer = None;
        }
        self.rev = self.rev.wrapping_add(1);
    }

    /// The query folded, or nothing where only commands are asked for.
    fn query(&self) -> String {
        match self.typed.strip_prefix(ACTIONS_ONLY) {
            Some(_) => String::new(),
            None => fold_search_query(&self.typed),
        }
    }

    /// What to ask the daemon for, once typing has paused, where search asks it anything: the text as typed. It is
    /// taken as asked, until [`Palette::found`] or [`Palette::not_searched`].
    pub fn to_ask(&mut self) -> Option<String> {
        if self.typed.trim().is_empty() || self.typed.starts_with(ACTIONS_ONLY) || self.is_keys() {
            if self.answer.take().is_some() {
                self.rev = self.rev.wrapping_add(1);
            }
            self.asked = None;
            return None;
        }
        self.asked = Some(fold_search_query(&self.typed));
        Some(self.typed.clone())
    }

    /// The daemon found these for what was last asked.
    pub fn found(&mut self, threads: Vec<FoundThread>, messages: Vec<FoundMessage>) {
        if let Some(query) = self.asked.take() {
            self.answer = Some(Answer { query, threads, messages });
            self.rev = self.rev.wrapping_add(1);
        }
    }

    /// The daemon could not be asked, or its link dropped before it answered.
    pub fn not_searched(&mut self, dropped: bool) {
        self.asked = None;
        self.said = Some(match dropped {
            true => format!("Not searched, as {DROPPED}."),
            false => "Not searched, as the daemon cannot be reached.".to_owned(),
        });
    }

    /// Said under the rows until what is typed changes, as why a thread chosen could not open.
    pub fn tell(&mut self, said: String) {
        self.said = Some(said);
    }

    /// Said under the rows, of why threads and messages are not among them.
    pub fn said(&self) -> Option<&str> {
        self.said.as_deref()
    }

    /// Each heading with its rows, in the order shown.
    pub fn sections(&self, list: &dyn Listing) -> Vec<Section> {
        self.with_sections(list, |sections| sections.to_vec())
    }

    fn with_sections<R>(&self, list: &dyn Listing, f: impl FnOnce(&[Section]) -> R) -> R {
        self.ensure_sections(list);
        let cache = self.cache.0.borrow();
        let sections = &cache.as_ref().expect("populated above").sections;
        f(sections)
    }

    fn with_selected<R>(&self, list: &dyn Listing, f: impl FnOnce(Option<&Choice>) -> R) -> R {
        self.with_sections(list, |sections| {
            let mut flat = sections.iter().flat_map(|(_, choices)| choices.iter());
            let selected = match self.chosen {
                Some(chosen) => flat.find(|choice| self.choice_key(choice, list) == chosen),
                None => flat.next(),
            };
            f(selected)
        })
    }

    fn ensure_sections(&self, list: &dyn Listing) {
        let unused = self.is_keys() || self.typed.starts_with(ACTIONS_ONLY);
        if unused {
            if self
                .cache
                .0
                .borrow()
                .as_ref()
                .is_some_and(|cached| cached.rev == self.rev && cached.list_key == ListKey::Unused)
            {
                return;
            }
            let sections = self.compute_sections(list, None, None);
            *self.cache.0.borrow_mut() = Some(CachedSections { rev: self.rev, list_key: ListKey::Unused, sections });
            return;
        }
        let machine = list.machine();
        if let Some(stamp) = list.revision() {
            let key = ListKey::Stamped(machine, stamp);
            if self.cache.0.borrow().as_ref().is_some_and(|cached| cached.rev == self.rev && cached.list_key == key) {
                return;
            }
            let sections = self.compute_sections(list, None, None);
            *self.cache.0.borrow_mut() = Some(CachedSections { rev: self.rev, list_key: key, sections });
            return;
        }
        // Fallback fingerprint for listings that do not track a monotonic revision.
        let query_empty = fold_search_query(&self.typed).is_empty();
        let listed = list.listed();
        let pickable = (!query_empty).then(|| list.pickable());
        let mut hasher = DefaultHasher::new();
        listed.len().hash(&mut hasher);
        if query_empty {
            for (at, _) in &listed {
                at.hash(&mut hasher);
            }
        } else {
            for (at, thread) in &listed {
                at.hash(&mut hasher);
                if at.machine != machine {
                    thread.title.hash(&mut hasher);
                }
            }
            if let Some(pickable) = &pickable {
                pickable.len().hash(&mut hasher);
                for project in pickable {
                    project.key.hash(&mut hasher);
                    project.at.hash(&mut hasher);
                    project.title.hash(&mut hasher);
                    project.folder.hash(&mut hasher);
                    project.on.hash(&mut hasher);
                    project.names.hash(&mut hasher);
                }
            }
            if let Some(answer) = &self.answer {
                for found in &answer.threads {
                    let at = ThreadAt::new(machine, found.thread);
                    if let Some(summary) = list.summary(at) {
                        true.hash(&mut hasher);
                        summary.title.hash(&mut hasher);
                        summary.project.hash(&mut hasher);
                        let branch = match &summary.head {
                            Some(Head::Branch(branch)) => Some(branch.as_str()),
                            _ => None,
                        };
                        branch.hash(&mut hasher);
                        list.project_title(ProjectAt::new(machine, summary.project)).hash(&mut hasher);
                    } else {
                        false.hash(&mut hasher);
                    }
                }
                for found in &answer.messages {
                    let at = ThreadAt::new(machine, found.thread);
                    list.summary(at).is_some().hash(&mut hasher);
                }
            }
        }
        let key = ListKey::Fingerprinted(machine, hasher.finish());
        if self.cache.0.borrow().as_ref().is_some_and(|cached| cached.rev == self.rev && cached.list_key == key) {
            return;
        }
        let sections = self.compute_sections(list, Some(listed), pickable);
        *self.cache.0.borrow_mut() = Some(CachedSections { rev: self.rev, list_key: key, sections });
    }

    fn compute_sections<'a>(
        &self,
        list: &'a dyn Listing,
        pre_listed: Option<Vec<(ThreadAt, &'a ThreadSummary)>>,
        pre_pickable: Option<Vec<PickableProject>>,
    ) -> Vec<Section> {
        let (offered, pages, first) = match &self.kind {
            Kind::Keys { listed, .. } => {
                let matching = keys::matching(listed, &self.typed).into_iter();
                let rows = |places: Vec<(usize, usize)>| places.into_iter().map(|(s, at)| Choice::Key(s, at)).collect();
                return matching.map(|(heading, places)| (heading, rows(places))).collect();
            }
            Kind::Search { offered, pages, first } => (offered, pages, first),
        };
        let (actions_only, query) = match self.typed.strip_prefix(ACTIONS_ONLY) {
            Some(query) => (true, query),
            None => (false, self.typed.as_str()),
        };
        let query = fold_search_query(query);
        if query.is_empty() {
            let mut actions: Vec<_> = offered
                .iter()
                .enumerate()
                .filter(|(_, action)| action.unavailable.is_none())
                .map(|(at, _)| Choice::Command(at))
                .collect();
            if actions_only {
                if let Some((title, rows)) = first {
                    actions.retain(|choice| !rows.contains(choice));
                    return vec![(title, rows.clone()), ("More actions", actions)];
                }
                return vec![("Actions", actions)];
            }
            let machine = list.machine();
            let listed = pre_listed.unwrap_or_else(|| list.listed());
            let mut recent: Vec<ThreadAt> = listed
                .iter()
                .map(|(at, _)| *at)
                .filter(|at| at.machine == machine && Some(*at) != self.shown)
                .collect();
            recent.sort_unstable_by_key(|at| std::cmp::Reverse(at.id.0));
            if recent.is_empty() {
                return vec![("Actions", actions)];
            }
            let more = actions.split_off(actions.len().min(SECONDARY_LIMIT));
            recent.truncate(RECENT);
            let recent = recent.into_iter().map(|at| Choice::Thread(at, None)).collect();
            return vec![("Actions", actions), ("Recent Threads", recent), ("More Actions", more)];
        }
        let terms = |choice: Choice, terms: &[&str], typos: bool| {
            let matched = score_search_terms(&query, terms, typos)?;
            let (quality, group, strong) = (matched.quality, matched.group_quality, matched.strong);
            Some((choice, Rank { quality, group, strong, whole: quality >= WHOLE_WORD }))
        };
        let slash_prefix = query.strip_prefix('/');
        let actions = |typos: bool| -> (ScoredRows, ScoredRows) {
            let mut available = Vec::new();
            let mut unavailable = Vec::new();
            let mut named: Vec<&str> = Vec::new();
            for (at, offered) in offered.iter().enumerate() {
                let scored = if let Some(prefix) = slash_prefix {
                    let Some(slash) = crate::slash::OWN
                        .iter()
                        .find(|own| own.command == offered.command && own.name.starts_with(prefix))
                    else {
                        continue;
                    };
                    terms(Choice::Command(at), &[&format!("/{}", slash.name)], false)
                } else {
                    let entry = entry_of(offered.command);
                    named.clear();
                    named.extend([offered.title, entry.hint, entry.name]);
                    named.extend(offered.slash);
                    named.extend(entry.keywords.iter().copied());
                    terms(Choice::Command(at), &named, typos)
                };
                if let Some(row) = scored {
                    if offered.unavailable.is_some() {
                        unavailable.push(row);
                    } else {
                        available.push(row);
                    }
                }
            }
            for (at, page) in pages.iter().enumerate() {
                named.clear();
                named.push(page.name);
                named.extend(page.words.iter().copied());
                if let Some(row) = terms(Choice::Settings(at), &named, typos) {
                    available.push(row);
                }
            }
            (available, unavailable)
        };
        let machine = list.machine();
        let pickable = if actions_only { Vec::new() } else { pre_pickable.unwrap_or_else(|| list.pickable()) };
        let projects = |typos: bool| -> ScoredRows {
            let mut named: Vec<&str> = Vec::new();
            pickable
                .iter()
                .filter_map(|project| {
                    named.clear();
                    named.extend(project.names.iter().map(String::as_str));
                    let matched = score_search_terms(&query, &named, typos)?;
                    let (quality, group, strong) = (matched.quality, matched.group_quality, matched.strong);
                    Some((
                        Choice::Project(Box::new(project.clone())),
                        Rank { quality, group, strong, whole: quality >= WHOLE_WORD },
                    ))
                })
                .collect()
        };
        // Matched here again, though the daemon found them, so that every group ranks by one measure and a thread found
        // for earlier typing drops out once it no longer matches.
        let found: &[FoundThread] = self.answer.as_ref().map_or(&[], |answer| &answer.threads);
        let listed = if actions_only { Vec::new() } else { pre_listed.unwrap_or_else(|| list.listed()) };
        let threads = |typos: bool| -> ScoredRows {
            let matched = found.iter().filter_map(|found| {
                let at = ThreadAt::new(machine, found.thread);
                let summary = list.summary(at)?;
                let branch = match &summary.head {
                    Some(Head::Branch(branch)) => Some(branch.as_str()),
                    _ => None,
                };
                let project = list.project_title(ProjectAt::new(machine, summary.project));
                let matched = score_thread(&query, &summary.title, branch, project.as_deref(), typos)?;
                let group = if Some(at) == self.shown { 0.0 } else { matched.quality };
                let rank = Rank { quality: matched.quality, group, strong: matched.strong, whole: matched.whole_words };
                Some((Choice::Thread(at, found.hint.clone()), rank))
            });
            // The list already has these titles. Searching other machines' messages would send them the query.
            let elsewhere = listed
                .iter()
                .filter(|(at, _)| at.machine != machine)
                .filter_map(|(at, thread)| terms(Choice::Thread(*at, None), &[&thread.title], typos));
            matched.chain(elsewhere).collect()
        };
        let groups = |typos: bool| -> (Vec<(&'static str, ScoredRows)>, ScoredRows) {
            let (avail, unavail) = actions(typos);
            let grouped = match actions_only {
                true => vec![("Actions", avail)],
                false => vec![("Actions", avail), ("Threads", threads(typos)), ("Projects", projects(typos))],
            };
            (grouped, unavail)
        };
        let (mut matched, mut unavailable_rows) = groups(false);
        // Typo matches are noise beside a match at a word's start.
        let typos = !matched.iter().flat_map(|(_, rows)| rows).any(|(_, rank)| rank.strong);
        if typos {
            (matched, unavailable_rows) = groups(true);
        }
        matched.retain(|(_, rows)| !rows.is_empty());
        let mut matched: Vec<_> = matched.into_iter().map(|(heading, rows)| (heading, ranked(rows))).collect();
        let best = |rows: &[(Choice, Rank)]| rows.iter().map(|(_, rank)| match_class(rank.group)).max();
        matched.sort_by_key(|(_, rows)| std::cmp::Reverse(best(rows)));
        let threads_match = matched.iter().any(|(heading, _)| *heading == "Threads");
        let is_shown = |choice: &Choice| matches!(choice, Choice::Thread(thread, _) if Some(*thread) == self.shown);
        let mut sections: Vec<Section> = matched
            .into_iter()
            .map(|(heading, rows)| {
                let mut rows: Vec<Choice> = rows.into_iter().map(|(choice, _)| choice).collect();
                match heading {
                    "Threads" => {
                        rows.sort_by_key(is_shown);
                        rows.truncate(THREAD_LIMIT);
                    }
                    _ if threads_match => rows.truncate(SECONDARY_LIMIT),
                    _ => {}
                }
                (heading, rows)
            })
            .collect();
        if !actions_only && self.answer.as_ref().is_some_and(|answer| !answer.messages.is_empty()) {
            let shown: Vec<ThreadAt> = sections
                .iter()
                .flat_map(|(_, rows)| rows)
                .filter_map(|choice| match choice {
                    Choice::Thread(at, _) if at.machine == machine => Some(*at),
                    _ => None,
                })
                .collect();
            let messages = self.answer.iter().flat_map(|answer| &answer.messages).filter(|found| {
                let at = ThreadAt::new(machine, found.thread);
                list.summary(at).is_some() && !shown.contains(&at)
            });
            let messages: Vec<Choice> = messages.cloned().map(Choice::Message).collect();
            if !messages.is_empty() {
                sections.push(("In messages", messages));
            }
        }
        let unavailable: Vec<_> = ranked(unavailable_rows).into_iter().map(|(choice, _)| choice).collect();
        if !unavailable.is_empty() {
            sections.push(("Unavailable", unavailable));
        }
        sections
    }

    /// Every row, in the order shown.
    pub fn choices(&self, list: &dyn Listing) -> Vec<Choice> {
        self.with_sections(list, |sections| sections.iter().flat_map(|(_, choices)| choices.iter().cloned()).collect())
    }

    pub fn choice_key(&self, choice: &Choice, list: &dyn Listing) -> ChoiceKey {
        match choice {
            Choice::Command(at) => ChoiceKey::Command(self.offered()[*at].command),
            Choice::Settings(at) => ChoiceKey::Settings(*at),
            Choice::Project(project) => ChoiceKey::Project(project.key),
            Choice::Thread(thread, _) => ChoiceKey::Thread(*thread),
            Choice::Message(found) => ChoiceKey::Message(ThreadAt::new(list.machine(), found.thread), found.item),
            Choice::Key(section, at) => ChoiceKey::Key(*section, *at),
        }
    }

    /// Where the chosen row is among `choices`: the first, until one is chosen.
    pub fn at(&self, choices: &[Choice], list: &dyn Listing) -> Option<usize> {
        match self.chosen {
            Some(chosen) => choices.iter().position(|choice| self.choice_key(choice, list) == chosen),
            None => (!choices.is_empty()).then_some(0),
        }
    }

    pub fn selected(&self, list: &dyn Listing) -> Option<Choice> {
        self.with_selected(list, |choice| choice.cloned())
    }

    /// The row above the chosen one is chosen, or the first.
    pub fn up(&mut self, list: &dyn Listing) {
        let next = self.with_sections(list, |sections| {
            let mut flat = sections.iter().flat_map(|(_, choices)| choices.iter());
            let first = flat.next()?;
            let Some(chosen) = self.chosen else {
                return Some(self.choice_key(first, list));
            };
            if self.choice_key(first, list) == chosen {
                return Some(chosen);
            }
            let mut previous = first;
            for choice in flat {
                if self.choice_key(choice, list) == chosen {
                    return Some(self.choice_key(previous, list));
                }
                previous = choice;
            }
            Some(self.choice_key(first, list))
        });
        self.chosen = next;
    }

    /// The row under the chosen one is chosen, or the last.
    pub fn down(&mut self, list: &dyn Listing) {
        let next = self.with_sections(list, |sections| {
            let mut flat = sections.iter().flat_map(|(_, choices)| choices.iter());
            let first = flat.next()?;
            let Some(chosen) = self.chosen else {
                let target = flat.next().unwrap_or(first);
                return Some(self.choice_key(target, list));
            };
            if self.choice_key(first, list) == chosen {
                let target = flat.next().unwrap_or(first);
                return Some(self.choice_key(target, list));
            }
            while let Some(choice) = flat.next() {
                if self.choice_key(choice, list) == chosen {
                    let target = flat.next().unwrap_or(choice);
                    return Some(self.choice_key(target, list));
                }
            }
            Some(self.choice_key(first, list))
        });
        self.chosen = next;
    }

    /// The row so known is chosen, as a pointer chooses it.
    pub fn choose(&mut self, key: ChoiceKey) {
        self.chosen = Some(key);
    }

    /// What comes of the chosen row: nothing for a command that cannot run, or a key of the keys view.
    pub fn chosen(&self, list: &dyn Listing) -> Option<Chosen> {
        self.with_selected(list, |selected| {
            Some(match selected? {
                Choice::Command(at) => {
                    let offered = &self.offered()[*at];
                    offered.unavailable.is_none().then_some(Chosen::Run(offered.command))?
                }
                Choice::Settings(at) => Chosen::Settings(*at),
                Choice::Project(project) => Chosen::Project { key: project.key, at: project.at },
                Choice::Thread(thread, _) => Chosen::Open(*thread),
                Choice::Message(found) => {
                    let thread = ThreadAt::new(list.machine(), found.thread);
                    Chosen::Find { thread, item: found.item, find: found.find.clone() }
                }
                Choice::Key(..) => return None,
            })
        })
    }

    /// What the chosen command acts on, for the dialog's bar.
    pub fn target(&self, list: &dyn Listing) -> Option<String> {
        self.with_selected(list, |selected| match selected? {
            Choice::Command(at) => self.offered()[*at].target.clone(),
            _ => None,
        })
    }

    /// The keys it names: enter goes unnamed while the chosen command cannot run.
    pub fn hints(&self, list: &dyn Listing) -> &'static [Hint] {
        if self.is_keys() {
            return KEYS_VIEW_HINTS;
        }
        let blocked = self.with_selected(
            list,
            |selected| matches!(selected, Some(Choice::Command(at)) if self.offered()[*at].unavailable.is_some()),
        );
        if blocked { &HINTS[1..] } else { HINTS }
    }

    /// Said in place of the rows where none match, once it is known that none do.
    pub fn nothing(&self) -> Option<&'static str> {
        let actions_only = self.typed.starts_with(ACTIONS_ONLY);
        let answered = self.answer.as_ref().is_some_and(|answer| answer.query == self.query());
        match (self.is_keys(), actions_only) {
            (true, _) => Some("No keys match your search."),
            (false, true) => Some("No matching actions."),
            (false, false) => answered.then_some("No matching commands, projects, or threads."),
        }
    }
}

/// Of a thread's row, the project named at its right where what matched is not the project, and else nothing.
pub fn beside(choice: &Choice) -> bool {
    match choice {
        Choice::Thread(_, Some(found)) => found.field != HintField::Project,
        Choice::Message(_) => true,
        _ => false,
    }
}

/// What a thread's row says under its title where nothing found in it says more: its machine where that is not the
/// one searched, its project, its branch, and its provider, each as it is, for the app to make fit.
pub fn described(list: &dyn Listing, at: ThreadAt) -> Vec<String> {
    let Some(summary) = list.summary(at) else { return Vec::new() };
    let machine = if at.machine != list.machine() { list.name(at.machine) } else { String::new() };
    let project = list.project_title(ProjectAt::new(at.machine, summary.project)).unwrap_or_default();
    let branch = branch_named(summary.head.as_ref(), summary.worktree);
    let parts = [machine, project, branch, provider_name(&summary.agent).to_owned()];
    parts.into_iter().filter(|part| !part.is_empty()).collect()
}

/// The words found, cut where the daemon marked what matched: each piece with whether it is marked. Control characters
/// are dropped from each piece rather than from `text`, so the marks stay where they were made.
pub fn marked(text: &str, marks: &[MarkedSpan]) -> Vec<(String, bool)> {
    let characters: Vec<char> = text.chars().collect();
    let piece = |from: usize, to: usize| -> String {
        characters[from..to].iter().filter(|character| !character.is_control()).collect()
    };
    let mut pieces = Vec::new();
    let mut from = 0;
    for mark in marks {
        let (start, end) = (mark.start as usize, (mark.end as usize).min(characters.len()));
        if start < from || start >= end {
            continue;
        }
        pieces.push((piece(from, start), false));
        pieces.push((piece(start, end), true));
        from = end;
    }
    pieces.push((piece(from, characters.len()), false));
    pieces
}

/// What goes before a found message's words: whose they are.
pub fn whose(found: &FoundMessage) -> &'static str {
    if found.user { "You: " } else { "Agent: " }
}

/// What goes before the words of a thread that matched other than in its title.
pub fn field(found: &Found) -> &'static str {
    match found.field {
        HintField::Branch => "Branch: ",
        HintField::Project => "Project: ",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_protocol::{ProjectId, ThreadId, ThreadPlace, ThreadState};

    struct TestListing {
        threads: Vec<(ThreadAt, ThreadSummary)>,
        rev: Option<u64>,
    }

    impl TestListing {
        fn push_thread(&mut self, id: u64, title: &str) {
            let at = ThreadAt::new(Machine::HERE, ThreadId(id));
            self.threads.push((
                at,
                ThreadSummary {
                    id: at.id,
                    project: ProjectId(1),
                    started_by: None,
                    agent: "codex".into(),
                    folder: "/work".into(),
                    title: title.into(),
                    state: ThreadState::Idle,
                    head: None,
                    worktree: false,
                    parent: None,
                    handed_off_from: None,
                    side_chat: false,
                    unseen: false,
                    place: ThreadPlace::default(),
                    titling: false,
                    pull_request: None,
                    issue_keys: Vec::new(),
                    tasks_running: 0,
                    commands_running: 0,
                    activity: Default::default(),
                    remote_children: Vec::new(),
                    active: None,
                    allowed: Vec::new(),
                },
            ));
            if let Some(rev) = &mut self.rev {
                *rev += 1;
            }
        }
    }

    impl Listing for TestListing {
        fn machine(&self) -> Machine {
            Machine::HERE
        }

        fn summary(&self, at: ThreadAt) -> Option<&ThreadSummary> {
            self.threads.iter().find(|(k, _)| *k == at).map(|(_, v)| v)
        }

        fn listed(&self) -> Vec<(ThreadAt, &ThreadSummary)> {
            self.threads.iter().map(|(at, s)| (*at, s)).collect()
        }

        fn project_title(&self, _: ProjectAt) -> Option<String> {
            None
        }

        fn pickable(&self) -> Vec<PickableProject> {
            Vec::new()
        }

        fn name(&self, _: Machine) -> String {
            "Here".into()
        }

        fn revision(&self) -> Option<u64> {
            self.rev
        }
    }

    #[test]
    fn palette_cache_invalidates_on_mutations_and_listing_changes() {
        let offered = vec![
            Offered {
                command: Command::NewThread,
                title: "New thread",
                key: None,
                slash: None,
                target: Some("workspace".into()),
                unavailable: None,
            },
            Offered {
                command: Command::Archive,
                title: "Archive thread",
                key: None,
                slash: None,
                target: None,
                unavailable: Some("No thread open".into()),
            },
        ];
        for initial_rev in [Some(1), None] {
            let mut listing = TestListing { threads: Vec::new(), rev: initial_rev };
            listing.push_thread(1, "Alpha work");
            let mut palette = Palette::search(offered.clone(), Vec::new(), None);
            assert_eq!(palette.sections(&listing).len(), 3);
            assert_eq!(palette.target(&listing).as_deref(), Some("workspace"));
            assert_eq!(palette.hints(&listing), HINTS);

            palette.down(&listing);
            assert_eq!(
                palette.selected(&listing),
                Some(Choice::Thread(ThreadAt::new(Machine::HERE, ThreadId(1)), None))
            );

            // Adding a thread must invalidate the cached sections for both stamped and unstamped listings.
            listing.push_thread(2, "Beta work");
            let recent = palette.sections(&listing);
            assert_eq!(recent[1].1.len(), 2);

            // Mutating offered via offered_mut must invalidate cached availability/hints.
            palette.typed("archive");
            assert_eq!(palette.hints(&listing), &HINTS[1..]);
            palette.offered_mut()[1].unavailable = None;
            assert_eq!(palette.hints(&listing), HINTS);
        }
    }
}
