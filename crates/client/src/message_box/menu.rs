//! The menu that completes the box apart from drawing it: `/` for Lithium's commands where it starts the message, `$`
//! for the agent's skills, and `@` for the folder's files. Each app tells it what the box holds and where its cursor
//! is, asks the library for what it wants, and draws its entries.

use super::slash;
use crate::keys::{Command, Hint};
use crate::machine::{FolderAt, Machine};
use lithium_protocol::{CommandList, FileEntry, Skill};
use std::borrow::Cow;

/// The most entries shown at once.
pub const MOST_SHOWN: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Command,
    Skill,
    Path,
}

/// `start` and `end` are bytes, from the mark to the cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Trigger {
    kind: Kind,
    query: String,
    start: usize,
    end: usize,
}

impl Trigger {
    /// A `/` word opens only where it starts the message, and one that holds another `/` or `\` is a path; a `$` word that
    /// is an amount of money opens nothing.
    fn at(text: &str, cursor: usize) -> Option<Self> {
        let cursor = cursor.min(text.len());
        let space = text[..cursor].char_indices().rev().find(|(_, character)| character.is_whitespace());
        let start = space.map_or(0, |(at, space)| at + space.len_utf8());
        let word = &text[start..cursor];
        let kind = match word.chars().next()? {
            '/' if !text[..start].trim().is_empty() => return None,
            '/' => {
                let to = text[cursor..].find(char::is_whitespace).map_or(text.len(), |at| cursor + at);
                if text[start + 1..to].contains(['/', '\\']) {
                    return None;
                }
                Kind::Command
            }
            '$' if is_amount(&word[1..]) => return None,
            '$' => Kind::Skill,
            '@' => Kind::Path,
            _ => return None,
        };
        Some(Self { kind, query: word[1..].to_owned(), start, end: cursor })
    }

    fn same(&self, other: &Self) -> bool {
        self.kind == other.kind && self.start == other.start
    }
}

fn is_amount(query: &str) -> bool {
    let query = query.trim_end_matches(['.', ',', ';', ':', '!', '?', ')']);
    let query = query.strip_prefix('.').unwrap_or(query);
    let Some(rest) = query.strip_prefix(|first: char| first.is_ascii_digit()) else { return false };
    let rest = rest.trim_start_matches(|character: char| character.is_ascii_digit() || ",._".contains(character));
    rest.is_empty()
        || rest.len() == 1 && "kKmMbBtT".contains(rest)
        || rest.len() > 1 && rest.starts_with(['e', 'E']) && rest[1..].chars().all(|digit| digit.is_ascii_digit())
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Action {
    Insert(String),
    /// A command that takes no argument, which enter sends and tab only writes.
    Run(String),
    /// Only where the files shown are those found for the word as typed now.
    Path(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub label: String,
    pub description: String,
    action: Action,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Listing {
    Awaited,
    Listed,
    Unavailable(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MenuContext {
    pub machine: Machine,
    pub agent: Option<String>,
    pub folder: String,
    /// Those of Lithium's commands the page allows, as [`slash::allowed`] says.
    pub commands: Vec<Command>,
}

impl MenuContext {
    pub fn folder_at(&self) -> FolderAt {
        FolderAt { machine: self.machine, folder: self.folder.clone() }
    }
}

/// The keys the menu can take; it takes no other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKey {
    Escape,
    Up,
    Down,
    Enter,
    Tab,
}

#[derive(Debug, PartialEq, Eq)]
pub enum MenuKeyOutcome {
    Taken,
    /// `cursor` is a byte offset.
    Chose {
        text: String,
        cursor: usize,
        then: Then,
    },
}

/// What follows a choice, once the box holds what it wrote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    Edit,
    Send,
}

struct Files<T> {
    asked: Option<(T, FolderAt, String)>,
    /// Shows until the answer to a later request comes.
    found: Option<(T, FolderAt, String, Vec<FileEntry>)>,
}

/// `T` names one asking of the daemon for files, as the app's way of reaching it gives out.
pub struct Menu<T> {
    open: Option<Trigger>,
    /// Does not open again while the cursor stays on it.
    dismissed: Option<Trigger>,
    /// `None` until the user moves the mark.
    marked: Option<Action>,
    context: MenuContext,
    /// What the agent's commands came to as the entries were last worked out.
    listing: Listing,
    files: Files<T>,
    entries: Vec<Entry>,
}

impl<T> Default for Menu<T> {
    fn default() -> Self {
        Self {
            open: None,
            dismissed: None,
            marked: None,
            context: MenuContext::default(),
            listing: Listing::Awaited,
            files: Files { asked: None, found: None },
            entries: Vec::new(),
        }
    }
}

impl<T: Copy + PartialEq> Menu<T> {
    pub fn context(&self) -> &MenuContext {
        &self.context
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub fn kind(&self) -> Option<Kind> {
        self.open.as_ref().map(|open| open.kind)
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// `cursor` is a byte offset. The files are asked for through `find_files`, given the machine's folder and the query, which
    /// answers `None` where the daemon could not be asked. The entries are worked out by [`Menu::offer`], which follows.
    pub fn follow(
        &mut self,
        text: &str,
        cursor: usize,
        edited: bool,
        context: MenuContext,
        find_files: impl FnOnce(FolderAt, String) -> Option<T>,
    ) {
        let at = Trigger::at(text, cursor);
        let dismissed =
            self.dismissed.as_ref().is_some_and(|dismissed| at.as_ref().is_some_and(|at| dismissed.same(at)));
        if !dismissed {
            self.dismissed = None;
        }
        let open = match (edited, dismissed) {
            (_, true) => None,
            (true, false) => at,
            (false, false) => at.filter(|at| self.open.as_ref().is_some_and(|open| open.same(at))),
        };
        let opened = |open: Option<&Trigger>| open.map(|open| (open.kind, open.query.clone()));
        let target = |context: &MenuContext| (context.machine, context.folder.clone(), context.agent.clone());
        // A mark is of one target's entries, so another's start unmarked.
        if opened(open.as_ref()) != opened(self.open.as_ref()) || target(&context) != target(&self.context) {
            self.marked = None;
        }
        self.open = open;
        self.context = context;
        self.ask_files(find_files);
    }

    /// The folder and agent whose commands the menu opens on, while it opens on them.
    pub fn wants_commands(&self) -> Option<(FolderAt, String)> {
        self.open.as_ref().filter(|open| matches!(open.kind, Kind::Command | Kind::Skill))?;
        Some((self.context.folder_at(), self.context.agent.clone()?))
    }

    /// The entries worked out with the agent's commands as offered now, `None` while they are awaited.
    pub fn offer(&mut self, offered: Option<&CommandList>) {
        self.listing = match offered {
            None => Listing::Awaited,
            Some(CommandList::Unavailable { reason }) => Listing::Unavailable(reason.clone()),
            Some(CommandList::Listed { .. }) => Listing::Listed,
        };
        self.entries = self.worked_out(offered);
    }

    /// The ticket of the files last asked for, while their answer is still awaited or shows.
    pub fn files_asked(&self) -> Option<T> {
        self.files.asked.as_ref().map(|(asked, ..)| *asked)
    }

    pub fn found(&mut self, ticket: T, entries: Vec<FileEntry>) {
        // Only the last request's answer shows, as the answers to those before may come after it.
        let Some((asked, folder, query)) = self.files.asked.clone().filter(|(asked, ..)| *asked == ticket) else {
            return;
        };
        self.files.found = Some((asked, folder, query, entries));
        if self.open.as_ref().is_some_and(|open| open.kind == Kind::Path) {
            self.entries = self.paths();
        }
    }

    fn ask_files(&mut self, find_files: impl FnOnce(FolderAt, String) -> Option<T>) {
        let Some(open) = self.open.as_ref().filter(|open| open.kind == Kind::Path) else { return };
        let (query, folder) = (open.query.trim().to_owned(), self.context.folder_at());
        if self.files.asked.as_ref().is_some_and(|(_, asked, typed)| *asked == folder && *typed == query) {
            return;
        }
        let ticket = find_files(folder.clone(), query.clone());
        self.files.asked = ticket.map(|ticket| (ticket, folder, query));
    }

    fn worked_out(&self, offered: Option<&CommandList>) -> Vec<Entry> {
        let Some(open) = &self.open else { return Vec::new() };
        let skills = match offered {
            Some(CommandList::Listed { skills, .. }) => &skills[..],
            _ => &[][..],
        };
        match open.kind {
            Kind::Command => self.commands_matching(open, offered),
            Kind::Skill => skills_matching(skills, &open.query),
            Kind::Path => self.paths(),
        }
    }

    /// Lithium's commands act only where they start the message, so the menu opens only there.
    fn commands_matching(&self, open: &Trigger, offered: Option<&CommandList>) -> Vec<Entry> {
        let query = open.query.trim().trim_start_matches('/').to_lowercase();
        let mut ranked: Vec<(u32, usize, Entry)> = Vec::new();
        let offers = |own: &&slash::Own| slash::offered(own, &self.context.commands, offered, &query);
        for (order, own) in slash::OWN.iter().filter(offers).enumerate() {
            // By name alone, since enter runs what matches: a provider's name such as `context` must not find
            // `compact` by its description.
            let score = match query.is_empty() {
                true => Some(0),
                false => matching(own.name, &query, [0, 2, 4, 6], Some(100), &['-', '_', '/']),
            };
            let action = if own.argument {
                Action::Insert(format!("/{} ", own.name))
            } else {
                Action::Run(format!("/{}", own.name))
            };
            let entry = Entry { label: format!("/{}", own.name), description: own.description.to_owned(), action };
            if let Some(score) = score {
                ranked.push((score, order, entry));
            }
        }
        ranked.sort_by_key(|(score, order, _)| (*score, *order));
        ranked.into_iter().map(|(_, _, entry)| entry).collect()
    }

    fn paths(&self) -> Vec<Entry> {
        let Some((_, folder, _, entries)) = &self.files.found else { return Vec::new() };
        if *folder != self.context.folder_at() {
            return Vec::new();
        }
        entries
            .iter()
            .map(|entry| {
                let (folder, name) = entry.path.rsplit_once('/').unwrap_or(("", &entry.path));
                let label = if entry.folder { format!("{name}/") } else { name.to_owned() };
                Entry { label, description: folder.to_owned(), action: Action::Path(entry.path.clone()) }
            })
            .collect()
    }

    /// The files asked for are forgotten, unless their answer shows, as the link that would answer them is gone.
    pub fn unasked(&mut self) {
        if self.files.asked.as_ref().map(|(asked, ..)| *asked) != self.files.found.as_ref().map(|(found, ..)| *found) {
            self.files.asked = None;
        }
    }

    fn waiting(&self) -> bool {
        match self.kind() {
            Some(Kind::Command | Kind::Skill) => self.listing == Listing::Awaited && self.context.agent.is_some(),
            Some(Kind::Path) => match (&self.files.asked, &self.files.found) {
                (Some((asked, ..)), Some((found, ..))) => found != asked,
                (Some(_), None) => true,
                _ => false,
            },
            None => false,
        }
    }

    /// What the menu says while it has no entries.
    pub fn empty(&self) -> Cow<'_, str> {
        let kind = self.kind();
        if self.waiting() {
            return Cow::Borrowed(match kind {
                Some(Kind::Path) => "Searching workspace files...",
                _ => "Searching workspace skills...",
            });
        }
        if let Listing::Unavailable(reason) = &self.listing {
            return Cow::Borrowed(reason);
        }
        Cow::Borrowed(match kind {
            Some(Kind::Skill) => "No skills found. Try / to browse commands.",
            Some(Kind::Path) => "No matching files or folders.",
            _ => "No matching command.",
        })
    }

    /// The entry marked, the first until the user moves the mark.
    pub fn mark(&self) -> Option<usize> {
        match &self.marked {
            None => (!self.entries.is_empty()).then_some(0),
            Some(action) => self.entries.iter().position(|entry| &entry.action == action),
        }
    }

    /// As a click on the entry marks it.
    pub fn mark_at(&mut self, at: usize) -> bool {
        let Some(entry) = self.entries.get(at) else { return false };
        self.marked = Some(entry.action.clone());
        true
    }

    /// Returns `None` for a key left to the box: every key while the menu is not `shown`, and enter and tab while it
    /// has no entries.
    pub fn key(&mut self, key: MenuKey, text: &str, shown: bool) -> Option<MenuKeyOutcome> {
        let open = self.open.clone().filter(|_| shown)?;
        if key == MenuKey::Escape {
            self.dismissed = Some(open);
            self.open = None;
            self.entries.clear();
            return Some(MenuKeyOutcome::Taken);
        }
        let count = self.entries.len();
        let choosing = matches!(key, MenuKey::Enter | MenuKey::Tab);
        if count == 0 {
            return (self.marked.is_some() && choosing).then_some(MenuKeyOutcome::Taken);
        }
        if matches!(key, MenuKey::Up | MenuKey::Down) {
            // With none marked yet, down marks the first and up the last.
            let at = self.marked.as_ref().and_then(|_| self.mark());
            let next = if key == MenuKey::Down {
                at.map_or(0, |at| (at + 1) % count)
            } else {
                at.map_or(count - 1, |at| (at + count - 1) % count)
            };
            self.marked = Some(self.entries[next].action.clone());
            return Some(MenuKeyOutcome::Taken);
        }
        let Some(mark) = self.mark() else { return Some(MenuKeyOutcome::Taken) };
        let entry = self.entries[mark].clone();
        let (replacement, then) = match entry.action {
            Action::Insert(replacement) => (replacement, Then::Edit),
            Action::Run(command) if key == MenuKey::Enter => (command, Then::Send),
            Action::Run(command) => (format!("{command} "), Then::Edit),
            Action::Path(path) => {
                let current = self.files.found.as_ref().is_some_and(|(_, folder, query, _)| {
                    *folder == self.context.folder_at() && *query == open.query.trim()
                });
                if !current {
                    return Some(MenuKeyOutcome::Taken);
                }
                (format!("{} ", link(&path)), Then::Edit)
            }
        };
        // A replacement that ends in a space takes the place of one already after the word.
        let end = if replacement.ends_with(' ') && text[open.end..].starts_with(' ') { open.end + 1 } else { open.end };
        let text = format!("{}{replacement}{}", &text[..open.start], &text[end..]);
        self.open = None;
        self.entries.clear();
        Some(MenuKeyOutcome::Chose { text, cursor: open.start + replacement.len(), then })
    }

    pub fn hints(&self) -> &'static [Hint] {
        const EMPTY: &[Hint] = &[Hint::own("esc", "close")];
        const OFFERING: &[Hint] = &[Hint::own("enter", "choose"), Hint::own("↑↓", "move"), Hint::own("esc", "close")];
        if self.entries.is_empty() { EMPTY } else { OFFERING }
    }

    /// Whether the menu takes the key a hint names, as it shows.
    pub fn takes(&self, key: &str) -> bool {
        key == "esc" || !self.entries.is_empty() && ["enter", "tab", "↑↓"].contains(&key)
    }
}

fn skills_matching(skills: &[Skill], query: &str) -> Vec<Entry> {
    let query = query.trim().to_lowercase();
    let entry = |skill: &Skill| Entry {
        label: skill.name.clone(),
        description: skill.description.clone().unwrap_or_else(|| "Run provider skill".to_owned()),
        action: Action::Insert(format!("${} ", skill.name)),
    };
    if query.is_empty() {
        return skills.iter().map(entry).collect();
    }
    let mut ranked: Vec<(u32, &Skill)> =
        skills.iter().filter_map(|skill| Some((skill_score(skill, &query)?, skill))).collect();
    ranked.sort_by(|(left, left_skill), (right, right_skill)| {
        left.cmp(right).then(left_skill.name.cmp(&right_skill.name))
    });
    ranked.into_iter().map(|(_, skill)| entry(skill)).collect()
}

fn skill_score(skill: &Skill, query: &str) -> Option<u32> {
    let name = matching(&skill.name.to_lowercase(), query, [0, 2, 4, 6], Some(100), &['-', '_', '/']);
    let description = skill.description.as_deref().unwrap_or_default().to_lowercase();
    let description = matching(&description, query, [30, 32, 34, 36], None, &[' ', '-', '_', '/']);
    name.into_iter().chain(description).min()
}

/// Lower is better. `whole`, `start`, `word`, and `anywhere` are the bases for a match of each kind, a word starting
/// after one of `marks`; `apart`, if given, scores the query's characters in order but apart.
pub fn matching(
    value: &str,
    query: &str,
    [whole, start, word, anywhere]: [u32; 4],
    apart: Option<u32>,
    marks: &[char],
) -> Option<u32> {
    if value.is_empty() || query.is_empty() {
        return None;
    }
    let longer = u32::try_from(value.len().saturating_sub(query.len()).min(64)).unwrap_or(64);
    let at = |index: usize| u32::try_from(index.saturating_mul(2)).unwrap_or(u32::MAX / 2);
    if value == query {
        return Some(whole);
    }
    if value.starts_with(query) {
        return Some(start + longer);
    }
    let boundary = marks.iter().filter_map(|mark| value.find(&format!("{mark}{query}")).map(|index| index + 1)).min();
    if let Some(index) = boundary {
        return Some((word + longer).saturating_add(at(index)));
    }
    if let Some(index) = value.find(query) {
        return Some((anywhere + longer).saturating_add(at(index)));
    }
    let base = apart?;
    let mut wanted = query.chars().peekable();
    let (mut first, mut last, mut gaps) = (None, 0usize, 0usize);
    for (index, character) in value.chars().enumerate() {
        if wanted.peek() != Some(&character) {
            continue;
        }
        wanted.next();
        match first {
            Some(_) => gaps += index - last - 1,
            None => first = Some(index),
        }
        last = index;
        if wanted.peek().is_none() {
            let first = first.unwrap_or(index);
            let span = last - first + 1 - query.chars().count();
            let score = first * 2 + gaps * 3 + span + usize::try_from(longer).unwrap_or(64);
            return Some(base.saturating_add(u32::try_from(score).unwrap_or(u32::MAX / 2)));
        }
    }
    None
}

/// The agent reads the file from the link's destination, so the path must come through whole whatever the name shows
/// as.
fn link(path: &str) -> String {
    let name = path.rsplit_once('/').map_or(path, |(_, name)| name);
    let mut label = String::new();
    for character in name.chars() {
        if "\\[]*_&".contains(character) {
            label.push('\\');
        }
        label.push(character);
    }
    let mut destination = String::new();
    for byte in path.bytes() {
        let kept = byte.is_ascii_alphanumeric() || b"-_.!~*';,/:@=+$".contains(&byte);
        if kept {
            destination.push(char::from(byte));
        } else {
            destination.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("[{label}]({destination})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_mentioned_as_a_link_its_name_escaped_and_its_path_kept_whole() {
        assert_eq!(link("src/my_file (1).rs"), "[my\\_file (1).rs](src/my_file%20%281%29.rs)");
    }
}
