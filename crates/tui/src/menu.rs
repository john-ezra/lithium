use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::fit::{columns, cut_end, one_line};
use crate::frame::Room;
use crate::keys::Hint;
use crate::theme::{BAR, LEFT, RIGHT};
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::data::{Command, CommandList, FileEntry, Skill};
use lithium_client::machine::{FolderAt, Machine};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::collections::HashSet;

const MOST_ROWS: usize = 8;

/// One clear row above the entries and one below.
pub const AROUND: u16 = 2;

const MODEL: (&str, &str) = ("model", "Switch response model for this thread");

/// T3 Code's, which start a side chat beside the thread with what follows them.
const SIDE_CHAT: [(&str, &str); 2] = [("side", "Ask a side question in a new side chat"), ("btw", "Same as /side")];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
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
    /// A `/` word that holds another `/` or `\` is a path, and a `$` word that is an amount of money opens nothing.
    fn at(text: &str, cursor: usize) -> Option<Self> {
        let cursor = cursor.min(text.len());
        let space = text[..cursor].char_indices().rev().find(|(_, character)| character.is_whitespace());
        let start = space.map_or(0, |(at, space)| at + space.len_utf8());
        let word = &text[start..cursor];
        let kind = match word.chars().next()? {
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

/// Claude writes an optional argument as `[name]`, and a required one as `<name>`.
fn takes_argument(command: &Command) -> bool {
    command.hint.as_deref().map(str::trim).is_some_and(|hint| !hint.is_empty() && !hint.starts_with('['))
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
    Model,
    Insert(String),
    /// A command that takes no argument, which enter sends and tab only writes.
    Run(String),
    /// Only where the files shown are those found for the word as typed now.
    Path(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    label: String,
    description: String,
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
    /// Whether the agent takes the user's choice of model, which `/model` needs.
    pub chooses: bool,
    /// A conversation to compact and nothing running or asking, which `/compact` needs.
    pub compacts: bool,
    /// A thread a side chat can be started beside, which `/side` and `/btw` need.
    pub side_chats: bool,
}

impl MenuContext {
    fn folder_at(&self) -> FolderAt {
        FolderAt { machine: self.machine, folder: self.folder.clone() }
    }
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
    ChooseModel,
    Send,
}

#[derive(Default)]
struct Files {
    asked: Option<(Ticket, FolderAt, String)>,
    /// Shows until the answer to a later request comes.
    found: Option<(Ticket, FolderAt, String, Vec<FileEntry>)>,
}

pub struct Menu {
    pub view: View,
    room: Room,
    open: Option<Trigger>,
    /// Does not open again while the cursor stays on it.
    dismissed: Option<Trigger>,
    /// `None` until the user moves the mark.
    marked: Option<usize>,
    context: MenuContext,
    /// What the agent's commands came to as the entries were last worked out.
    listing: Listing,
    files: Files,
    entries: Vec<Entry>,
    window: Window<usize>,
}

impl Menu {
    pub fn new(app: &App, room: &Room, clicks: &Clicks) -> Self {
        let view = dialog::popup(app).overflow(Overflow::Hidden).position(Edge::Left, BAR).position(Edge::Right, RIGHT);
        Self {
            window: Window::over(clicks, &view),
            view,
            room: room.clone(),
            open: None,
            dismissed: None,
            marked: None,
            context: MenuContext::default(),
            listing: Listing::Awaited,
            files: Files::default(),
            entries: Vec::new(),
        }
    }

    pub fn context(&self) -> &MenuContext {
        &self.context
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// `cursor` is a byte offset. The files are asked for through `find_files`, given the machine's folder and the query, which
    /// answers `None` where the daemon could not be asked. The entries are worked out by [`Menu::offer`], which follows.
    pub fn follow(
        &mut self,
        text: &str,
        cursor: usize,
        edited: bool,
        context: MenuContext,
        find_files: impl FnOnce(FolderAt, String) -> Option<Ticket>,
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
    pub fn files_asked(&self) -> Option<Ticket> {
        self.files.asked.as_ref().map(|(asked, ..)| *asked)
    }

    pub fn found(&mut self, ticket: Ticket, entries: Vec<FileEntry>) {
        // Only the last request's answer shows, as the answers to those before may come after it.
        let Some((asked, folder, query)) = self.files.asked.clone().filter(|(asked, ..)| *asked == ticket) else {
            return;
        };
        self.files.found = Some((asked, folder, query, entries));
        if self.open.as_ref().is_some_and(|open| open.kind == Kind::Path) {
            self.entries = self.paths();
        }
    }

    fn ask_files(&mut self, find_files: impl FnOnce(FolderAt, String) -> Option<Ticket>) {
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
        let (commands, skills) = match offered {
            Some(CommandList::Listed { commands, skills }) => (&commands[..], &skills[..]),
            _ => (&[][..], &[][..]),
        };
        match open.kind {
            Kind::Command => self.commands_matching(open, commands, skills),
            Kind::Skill => skills_matching(skills, &open.query),
            Kind::Path => self.paths(),
        }
    }

    /// A provider's command runs only where it starts the message, so commands are offered only there.
    fn commands_matching(&self, open: &Trigger, commands: &[Command], skills: &[Skill]) -> Vec<Entry> {
        let mut ranked: Vec<(u32, String, Entry)> = Vec::new();
        let query = open.query.trim().trim_start_matches('/').to_lowercase();
        let mut offer = |order: usize, kind: u8, name: &str, entry: Entry, score: Option<u32>| {
            if let Some(score) = if query.is_empty() { Some(0) } else { score } {
                // With nothing typed, entries keep their order.
                let tie = if query.is_empty() { format!("{order:08}") } else { format!("{kind}\0{name}") };
                ranked.push((score, tie, entry));
            }
        };
        let command_score = |name: &str, description: &str| {
            let name = matching(&name.to_lowercase(), &query, [0, 2, 4, 6], Some(100), &['-', '_', '/']);
            let description =
                matching(&description.to_lowercase(), &query, [20, 22, 24, 26], None, &[' ', '-', '_', '/']);
            name.into_iter().chain(description).min()
        };
        let mut own = Vec::new();
        if self.context.chooses {
            own.push((MODEL.0, MODEL.1, Action::Model));
        }
        if open.start == 0 && self.context.side_chats {
            own.extend(SIDE_CHAT.map(|(name, description)| (name, description, Action::Insert(format!("/{name} ")))));
        }
        // Left out: a provider's command named as one of Lithium's own, which does that job through the daemon, and one
        // named as a skill, which Claude lists as a command too.
        let hidden: HashSet<String> = own
            .iter()
            .map(|(name, ..)| (*name).to_owned())
            .chain(skills.iter().map(|skill| skill.name.to_lowercase()))
            .collect();
        let mut order = 0;
        for (name, description, action) in own {
            order += 1;
            let entry = Entry { label: format!("/{name}"), description: description.to_owned(), action };
            offer(order, 0, name, entry, command_score(name, description));
        }
        if open.start == 0 {
            for command in commands {
                if hidden.contains(&command.name.to_lowercase()) || command.name == "compact" && !self.context.compacts
                {
                    continue;
                }
                order += 1;
                let description = command.description.clone().or_else(|| command.hint.clone());
                let description = description.unwrap_or_else(|| "Run provider command".to_owned());
                let score = command_score(&command.name, &description);
                let action = if takes_argument(command) {
                    Action::Insert(format!("/{} ", command.name))
                } else {
                    Action::Run(format!("/{}", command.name))
                };
                let entry = Entry { label: format!("/{}", command.name), description, action };
                offer(order, 1, &command.name, entry, score);
            }
        }
        for skill in skills {
            order += 1;
            let score = match query.as_str() {
                "skill" => Some(0),
                query => {
                    let named = query.strip_prefix("skill:").unwrap_or(query);
                    let score = if named.is_empty() { Some(0) } else { skill_score(skill, named) };
                    score.or_else(|| "skill".starts_with(query).then_some(u32::MAX))
                }
            };
            let action = Action::Insert(format!("${} ", skill.name));
            let description = skill.description.clone().unwrap_or_default();
            let entry = Entry { label: format!("/skill:{}", skill.name), description, action };
            offer(order, 2, &skill.name, entry, score);
        }
        ranked.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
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

    pub fn unasked(&mut self) {
        if self.files.asked.as_ref().map(|(asked, ..)| *asked) != self.files.found.as_ref().map(|(found, ..)| *found) {
            self.files.asked = None;
        }
    }

    fn waiting(&self) -> bool {
        match self.open.as_ref().map(|open| open.kind) {
            Some(Kind::Command | Kind::Skill) => self.listing == Listing::Awaited && self.context.agent.is_some(),
            Some(Kind::Path) => match (&self.files.asked, &self.files.found) {
                (Some((asked, ..)), Some((found, ..))) => found != asked,
                (Some(_), None) => true,
                _ => false,
            },
            None => false,
        }
    }

    fn empty(&self, app: &App) -> String {
        let kind = self.open.as_ref().map(|open| open.kind);
        if self.waiting() {
            return match kind {
                Some(Kind::Path) => "Searching workspace files...",
                _ => "Searching workspace skills...",
            }
            .to_owned();
        }
        if let Listing::Unavailable(reason) = &self.listing {
            return one_line(app, reason);
        }
        match kind {
            Some(Kind::Skill) => "No skills found. Try / to browse provider commands.",
            Some(Kind::Path) => "No matching files or folders.",
            _ => "No matching command.",
        }
        .to_owned()
    }

    pub fn wants(&self) -> u16 {
        match &self.open {
            None => 0,
            Some(_) => u16::try_from(self.entries.len().clamp(1, MOST_ROWS)).unwrap_or(1),
        }
    }

    fn mark(&self) -> usize {
        self.marked.unwrap_or(0).min(self.entries.len().saturating_sub(1))
    }

    /// Returns `None` for a key left to the box: every key while the menu has no rows, and enter and tab while it has
    /// no entries.
    pub fn key(&mut self, key: &KeyEvent, text: &str, shown: bool) -> Option<MenuKeyOutcome> {
        let open = self.open.clone().filter(|_| shown)?;
        if key.matches("escape") {
            self.dismissed = Some(open);
            self.open = None;
            self.entries.clear();
            return Some(MenuKeyOutcome::Taken);
        }
        let count = self.entries.len();
        if count == 0 {
            return None;
        }
        if key.matches("up") || key.matches("down") {
            // With none marked yet, down marks the first and up the last.
            let at = self.marked.map_or(if key.matches("down") { count - 1 } else { 0 }, |at| at.min(count - 1));
            self.marked = Some(if key.matches("down") { (at + 1) % count } else { (at + count - 1) % count });
            return Some(MenuKeyOutcome::Taken);
        }
        if !(key.matches("enter") || key.matches("tab")) {
            return None;
        }
        let entry = self.entries[self.mark()].clone();
        let (replacement, then) = match entry.action {
            Action::Model => (String::new(), Then::ChooseModel),
            Action::Insert(replacement) => (replacement, Then::Edit),
            Action::Run(command) if key.matches("enter") => (command, Then::Send),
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

    pub fn point(&mut self, row: RowClick) -> Option<PointerAction> {
        self.marked = Some(self.window.pointed(row)?);
        Some(PointerAction::enter())
    }

    pub fn lay_out(&self, app: &App, rows: u16, above: u16) {
        let theme = app.theme();
        dialog::fill(app, &self.view);
        self.view.clear();
        self.view.position(Edge::Bottom, above).height(rows + AROUND).visible(rows > 0);
        if rows == 0 {
            return;
        }
        let row_columns = usize::from(self.room.width().saturating_sub(BAR + RIGHT));
        let lead = usize::from(LEFT - BAR);
        let inside = row_columns.saturating_sub(lead + 1);
        if self.entries.is_empty() {
            let said = Text::new(app, cut_end(app, &self.empty(app), inside)).fg(theme.muted).wrap(WrapMode::None);
            self.view.add(&View::new(app).row().padding_edge(Edge::Left, LEFT - BAR).child(&said));
            return;
        }
        let mark = self.mark();
        let shown = self.window.show_with(self.entries.len(), usize::from(rows), mark);
        let widest = self.entries[shown.clone()].iter().map(|entry| columns(app, &one_line(app, &entry.label)));
        let widest = widest.max().unwrap_or(0).min(inside / 2);
        for (at, entry) in self.entries.iter().enumerate().skip(shown.start).take(shown.len()) {
            let row = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            if at == mark {
                row.bg(theme.highlight_bg);
            }
            let mark = if at == mark { "› " } else { "  " };
            let label = cut_end(app, &one_line(app, &entry.label), widest);
            let label = Text::new(app, label).width(u16::try_from(widest).unwrap_or(u16::MAX)).wrap(WrapMode::None);
            row.add(&Text::new(app, mark).shrink(0.0).wrap(WrapMode::None)).add(&label);
            let beside = inside.saturating_sub(widest + 2);
            if !entry.description.is_empty() && beside > 0 {
                let description = format!("  {}", cut_end(app, &one_line(app, &entry.description), beside));
                row.add(&Text::new(app, description).fg(theme.muted).wrap(WrapMode::None));
            }
            self.window.row(&row, at);
            self.view.add(&row);
        }
    }

    pub fn hints(&self) -> &'static [Hint] {
        const EMPTY: &[Hint] = &[Hint::own("esc", "close")];
        const OFFERING: &[Hint] = &[Hint::own("enter", "choose"), Hint::own("↑↓", "move"), Hint::own("esc", "close")];
        if self.entries.is_empty() { EMPTY } else { OFFERING }
    }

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
pub(crate) fn matching(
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
