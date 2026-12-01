//! The menus that open above the message box as the user types, as T3 Code's composer opens them: `/` for commands,
//! `$` for skills, and `@` for the files and folders in the thread's folder. Each opens on the word the cursor ends,
//! narrows as more is typed, and puts what is chosen in place of that word. It is a popup, as T3 Code's floats over
//! its thread and opencode's sits on its prompt: it floats over the page, on the message box and as wide, which keeps
//! the keyboard, and moves nothing under it.

use crate::click::{Clicked, Clicks, Pointed};
use crate::dialog;
use crate::fit::{columns, cut_end, one_line};
use crate::frame::Room;
use crate::keys::Hint;
use crate::theme::{BAR, LEFT, RIGHT};
use crate::window::Window;
use lithium_protocol::{ClientMessage, Command, CommandList, FileEntry, Skill};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// The most rows a menu shows at once; the one marked is kept among them.
const MOST_ROWS: usize = 8;

/// The rows of the menu's panel around its entries: one clear above them, and one below.
pub const AROUND: u16 = 2;

/// How long what an agent offers in a folder is kept before the daemon is asked again, as T3 Code keeps a provider's
/// commands and skills for a folder, since a provider may come to offer more, as Antigravity's sessions say.
const KEPT_FOR: Duration = Duration::from_secs(5 * 60);

/// The words of T3 Code's own `/model`, which shows the chooser.
const MODEL: (&str, &str) = ("/model", "Switch response model for this thread");

/// What a menu opens for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Command,
    Skill,
    Path,
}

/// The word a menu opens on: what kind, what was typed after its mark, and where it is in the text, by bytes, from its
/// mark to the cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Trigger {
    kind: Kind,
    query: String,
    start: usize,
    end: usize,
}

impl Trigger {
    /// The word that ends at `cursor` in `text`, if it opens a menu: one that starts with `/`, and holds no other `/`
    /// or `\` up to its end, which would make it a path; one that starts with `$` and is not an amount of money; or
    /// one that starts with `@`.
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

    /// Whether `other` is the same word, though more or less of it may be typed.
    fn same(&self, other: &Self) -> bool {
        self.kind == other.kind && self.start == other.start
    }
}

/// Whether `query`, after a `$`, is money, such as `5`, `9.99`, or `10k`, with any punctuation prose puts after one.
fn is_amount(query: &str) -> bool {
    let query = query.trim_end_matches(['.', ',', ';', ':', '!', '?', ')']);
    let query = query.strip_prefix('.').unwrap_or(query);
    let Some(rest) = query.strip_prefix(|first: char| first.is_ascii_digit()) else { return false };
    let rest = rest.trim_start_matches(|character: char| character.is_ascii_digit() || ",._".contains(character));
    rest.is_empty()
        || rest.len() == 1 && "kKmMbBtT".contains(rest)
        || rest.len() > 1 && rest.starts_with(['e', 'E']) && rest[1..].chars().all(|digit| digit.is_ascii_digit())
}

/// What choosing an entry of a menu does.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Action {
    /// Shows the chooser, the word taken away.
    Model,
    /// Puts this in place of the word.
    Insert(String),
    /// Puts a link to this path in place of the word, if the files shown are those found for the word as typed now.
    Path(String),
}

/// An entry of a menu.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    label: String,
    description: String,
    action: Action,
}

/// What the page around the message box says the menus may offer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Context {
    /// The agent of the thread shown, once known.
    pub agent: Option<String>,
    /// The folder the thread works in, which `@` searches.
    pub folder: String,
    /// Whether the agent takes the user's choice of what it runs on, which `/model` shows.
    pub chooses: bool,
    /// Whether the thread has a conversation to compact and nothing running or asking, which `/compact` needs.
    pub compacts: bool,
}

/// What a key did to the menu.
#[derive(Debug, PartialEq, Eq)]
pub enum Keyed {
    /// It moved the mark or closed the menu.
    Taken,
    /// It chose an entry, which puts `text` in the box with the cursor at the byte `cursor`, and shows the chooser too
    /// where `chooser`.
    Chose { text: String, cursor: usize, chooser: bool },
}

/// The files the daemon last found for `@`, and what it was asked last.
#[derive(Default)]
struct Files {
    /// The number of the last request, and the folder and query it asked for.
    asked: Option<(u64, String, String)>,
    /// The last answer to come to the request it answered, with the folder and query that asked for it, which shows
    /// until the answer to a later request comes.
    found: Option<(u64, String, String, Vec<FileEntry>)>,
}

pub struct Menu {
    pub view: View,
    theme: Theme,
    /// Where it draws.
    room: Room,
    /// The word whose menu shows, if one does.
    open: Option<Trigger>,
    /// The word whose menu escape closed, which does not open again while the cursor stays on it.
    dismissed: Option<Trigger>,
    /// The entry marked, by its place, if the user has moved the mark.
    marked: Option<usize>,
    context: Context,
    /// The commands and skills each agent offers in each folder, as the daemon said, and when, and those asked for.
    commands: HashMap<(String, String), (Instant, CommandList)>,
    asking: HashSet<(String, String)>,
    files: Files,
    requests: u64,
    /// The entries the menu shows, as last worked out.
    entries: Vec<Entry>,
    /// The entries that show, by their places.
    window: Window<usize>,
}

impl Menu {
    pub fn new(app: &App, room: &Room, clicks: &Clicks) -> Self {
        // Its sides are the message box's.
        let view = dialog::popup(app).overflow(Overflow::Hidden).position(Edge::Left, BAR).position(Edge::Right, RIGHT);
        Self {
            window: Window::over(clicks, &view),
            view,
            theme: app.theme(),
            room: room.clone(),
            open: None,
            dismissed: None,
            marked: None,
            context: Context::default(),
            commands: HashMap::new(),
            asking: HashSet::new(),
            files: Files::default(),
            requests: 0,
            entries: Vec::new(),
        }
    }

    /// Whether a menu shows.
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Follows the box's `text`, with the cursor at the byte `cursor`, on a page that offers what `context` says:
    /// after an edit, the word at the cursor opens its menu, unless escape closed it; after the cursor moved alone, a
    /// menu stays open only on its own word. It returns what to ask the daemon for the menu that shows.
    pub fn follow(&mut self, text: &str, cursor: usize, edited: bool, context: Context) -> Vec<ClientMessage> {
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
        if open.as_ref().map(|open| (open.kind, &open.query)) != self.open.as_ref().map(|open| (open.kind, &open.query))
        {
            self.marked = None;
        }
        self.open = open;
        self.context = context;
        let asks = self.asks();
        self.entries = self.worked_out();
        asks
    }

    /// The commands and skills `agent` offers in `folder`, as the daemon said.
    pub fn listed(&mut self, agent: &str, folder: &str, commands: CommandList) {
        let key = (agent.to_owned(), folder.to_owned());
        self.asking.remove(&key);
        self.commands.insert(key, (Instant::now(), commands));
        self.entries = self.worked_out();
    }

    /// The files the daemon found for the request numbered `request`.
    pub fn found(&mut self, request: u64, entries: Vec<FileEntry>) {
        // Only the last request's answer shows, as the answers to those before may come after it.
        let Some((asked, folder, query)) = self.files.asked.clone().filter(|(asked, ..)| *asked == request) else {
            return;
        };
        self.files.found = Some((asked, folder, query, entries));
        self.entries = self.worked_out();
    }

    /// What to ask the daemon for the menu that shows: the commands and skills of the thread's agent in its folder,
    /// unless it said within [`KEPT_FOR`], and the files that match the word, each time it changes.
    fn asks(&mut self) -> Vec<ClientMessage> {
        let Some(open) = &self.open else { return Vec::new() };
        let Context { agent, folder, .. } = &self.context;
        match open.kind {
            Kind::Command | Kind::Skill => {
                let Some(agent) = agent else { return Vec::new() };
                let key = (agent.clone(), folder.clone());
                let fresh = self.commands.get(&key).is_some_and(|(said, _)| said.elapsed() < KEPT_FOR);
                if fresh || !self.asking.insert(key) {
                    return Vec::new();
                }
                vec![ClientMessage::Commands { agent: agent.clone(), folder: folder.clone() }]
            }
            Kind::Path => {
                let query = open.query.trim().to_owned();
                if self.files.asked.as_ref().is_some_and(|(_, asked, typed)| asked == folder && *typed == query) {
                    return Vec::new();
                }
                self.requests += 1;
                self.files.asked = Some((self.requests, folder.clone(), query.clone()));
                vec![ClientMessage::Files { folder: folder.clone(), query, request: self.requests }]
            }
        }
    }

    /// The commands and skills the thread's agent offers in its folder, once the daemon has said.
    fn offered(&self) -> Option<&CommandList> {
        let agent = self.context.agent.clone()?;
        self.commands.get(&(agent, self.context.folder.clone())).map(|(_, commands)| commands)
    }

    /// The entries of the menu that shows, best first.
    fn worked_out(&self) -> Vec<Entry> {
        let Some(open) = &self.open else { return Vec::new() };
        let (commands, skills) = match self.offered() {
            Some(CommandList::Listed { commands, skills }) => (&commands[..], &skills[..]),
            _ => (&[][..], &[][..]),
        };
        match open.kind {
            Kind::Command => self.commands_matching(open, commands, skills),
            Kind::Skill => skills_matching(skills, &open.query),
            Kind::Path => self.paths(),
        }
    }

    /// The `/` menu's entries for the word `open`, as T3 Code ranks them: its own `/model`, the provider's commands,
    /// which run only where they start the message, but for those named as skills, and the skills.
    fn commands_matching(&self, open: &Trigger, commands: &[Command], skills: &[Skill]) -> Vec<Entry> {
        let skill_names: HashSet<String> = skills.iter().map(|skill| skill.name.to_lowercase()).collect();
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
        let mut order = 0;
        if self.context.chooses {
            let entry = Entry { label: MODEL.0.to_owned(), description: MODEL.1.to_owned(), action: Action::Model };
            offer(order, 0, "model", entry, command_score("model", MODEL.1));
        }
        if open.start == 0 {
            for command in commands {
                if skill_names.contains(&command.name.to_lowercase())
                    || command.name == "compact" && !self.context.compacts
                {
                    continue;
                }
                order += 1;
                let description = command.description.clone().or_else(|| command.hint.clone());
                let description = description.unwrap_or_else(|| "Run provider command".to_owned());
                let score = command_score(&command.name, &description);
                let action = Action::Insert(format!("/{} ", command.name));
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

    /// The `@` menu's entries: the files found for the word, each by its name, with the folder it is in.
    fn paths(&self) -> Vec<Entry> {
        let Some((_, folder, _, entries)) = &self.files.found else { return Vec::new() };
        if *folder != self.context.folder {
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

    /// Forgets every command and skill a daemon said, as for a page of another machine's, whose daemon is asked again.
    pub fn forget(&mut self) {
        self.commands.clear();
        self.asking.clear();
    }

    /// Forgets what was asked of the daemon and not answered, as for a link that dropped, so that it is asked again.
    pub fn unasked(&mut self) {
        self.asking.clear();
        if self.files.asked.as_ref().map(|(asked, ..)| *asked) != self.files.found.as_ref().map(|(found, ..)| *found) {
            self.files.asked = None;
        }
    }

    /// Whether the daemon has yet to say what the menu that shows offers.
    fn waiting(&self) -> bool {
        match self.open.as_ref().map(|open| open.kind) {
            Some(Kind::Command | Kind::Skill) => self.offered().is_none() && self.context.agent.is_some(),
            Some(Kind::Path) => match (&self.files.asked, &self.files.found) {
                (Some((asked, ..)), Some((found, ..))) => found < asked,
                (Some(_), None) => true,
                _ => false,
            },
            None => false,
        }
    }

    /// What the menu says in place of entries, when it has none.
    fn empty(&self, app: &App) -> String {
        let kind = self.open.as_ref().map(|open| open.kind);
        if self.waiting() {
            return match kind {
                Some(Kind::Path) => "Searching workspace files...",
                _ => "Searching workspace skills...",
            }
            .to_owned();
        }
        if let Some(CommandList::Unavailable { reason }) = self.offered() {
            return one_line(app, reason);
        }
        match kind {
            Some(Kind::Skill) => "No skills found. Try / to browse provider commands.",
            Some(Kind::Path) => "No matching files or folders.",
            _ => "No matching command.",
        }
        .to_owned()
    }

    /// The rows the menu that shows would take: one for each entry, as far as [`MOST_ROWS`], or one to say there are
    /// none; none while no menu shows.
    pub fn wants(&self) -> u16 {
        match &self.open {
            None => 0,
            Some(_) => u16::try_from(self.entries.len().clamp(1, MOST_ROWS)).unwrap_or(1),
        }
    }

    /// The entry the mark is on: the one the user moved it to, or else the first.
    fn mark(&self) -> usize {
        self.marked.unwrap_or(0).min(self.entries.len().saturating_sub(1))
    }

    /// Acts on `key` while a menu shows in `shown` rows, the box holding `text`, as T3 Code's composer does: up and
    /// down move the mark, round from either end, enter and tab choose the entry marked, and escape closes the menu
    /// until the cursor leaves its word. It returns `None` for a key the menu leaves to the box, as every key is while
    /// the menu has no rows, and enter and tab are while it has no entries.
    pub fn key(&mut self, key: &KeyEvent, text: &str, shown: bool) -> Option<Keyed> {
        let open = self.open.clone().filter(|_| shown)?;
        if key.matches("escape") {
            self.dismissed = Some(open);
            self.open = None;
            self.entries.clear();
            return Some(Keyed::Taken);
        }
        let count = self.entries.len();
        if count == 0 {
            return None;
        }
        if key.matches("up") || key.matches("down") {
            // With none marked yet, down marks the first and up the last.
            let at = self.marked.map_or(if key.matches("down") { count - 1 } else { 0 }, |at| at.min(count - 1));
            self.marked = Some(if key.matches("down") { (at + 1) % count } else { (at + count - 1) % count });
            return Some(Keyed::Taken);
        }
        if !(key.matches("enter") || key.matches("tab")) {
            return None;
        }
        let entry = self.entries[self.mark()].clone();
        let (replacement, chooser) = match entry.action {
            Action::Model => (String::new(), true),
            Action::Insert(replacement) => (replacement, false),
            Action::Path(path) => {
                let current =
                    self.files.found.as_ref().is_some_and(|(_, folder, query, _)| {
                        *folder == self.context.folder && *query == open.query.trim()
                    });
                if !current {
                    return Some(Keyed::Taken);
                }
                (format!("{} ", link(&path)), false)
            }
        };
        // A replacement that ends in a space takes the place of one already after the word.
        let end = if replacement.ends_with(' ') && text[open.end..].starts_with(' ') { open.end + 1 } else { open.end };
        let text = format!("{}{replacement}{}", &text[..open.start], &text[end..]);
        self.open = None;
        self.entries.clear();
        Some(Keyed::Chose { text, cursor: open.start + replacement.len(), chooser })
    }

    /// Puts the mark on the entry drawn on `row`, if it is one of the menu's, which enter then chooses.
    pub fn point(&mut self, row: Clicked) -> Option<Pointed> {
        self.marked = Some(self.window.pointed(row)?);
        Some(Pointed::enter())
    }

    /// Draws the menu in `rows` rows of entries, with its panel's rows around them, its foot `above` rows from the
    /// page's, which is the top of the message box; or hides it where it is given none. Its entries show from the one
    /// that keeps the mark in view, and what each names begins in the column the message's text does.
    pub fn lay_out(&self, app: &App, rows: u16, above: u16) {
        self.view.clear();
        self.view.position(Edge::Bottom, above).height(rows + AROUND).visible(rows > 0);
        if rows == 0 {
            return;
        }
        // The columns of a row, inside the panel's, and those of the space and the mark that lead what it names.
        let row_columns = usize::from(self.room.width().saturating_sub(BAR + RIGHT));
        let lead = usize::from(LEFT - BAR);
        let inside = row_columns.saturating_sub(lead + 1);
        if self.entries.is_empty() {
            let said = Text::new(app, cut_end(app, &self.empty(app), inside)).fg(self.theme.muted).wrap(WrapMode::None);
            self.view.add(&View::new(app).row().padding_edge(Edge::Left, LEFT - BAR).child(&said));
            return;
        }
        let mark = self.mark();
        let shown = self.window.show_with(self.entries.len(), usize::from(rows), mark);
        // The labels line up, so that their descriptions do too, and leave the descriptions at least half the row.
        let widest = self.entries[shown.clone()].iter().map(|entry| columns(app, &one_line(app, &entry.label)));
        let widest = widest.max().unwrap_or(0).min(inside / 2);
        for (at, entry) in self.entries.iter().enumerate().skip(shown.start).take(shown.len()) {
            let row = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            if at == mark {
                row.bg(self.theme.highlight_bg);
            }
            let mark = if at == mark { "› " } else { "  " };
            let label = cut_end(app, &one_line(app, &entry.label), widest);
            let label = Text::new(app, label).width(u16::try_from(widest).unwrap_or(u16::MAX)).wrap(WrapMode::None);
            row.add(&Text::new(app, mark).shrink(0.0).wrap(WrapMode::None)).add(&label);
            let beside = inside.saturating_sub(widest + 2);
            if !entry.description.is_empty() && beside > 0 {
                let description = format!("  {}", cut_end(app, &one_line(app, &entry.description), beside));
                row.add(&Text::new(app, description).fg(self.theme.muted).wrap(WrapMode::None));
            }
            self.window.row(&row, at);
            self.view.add(&row);
        }
    }

    /// The keys the menu that shows takes, for the keys line.
    pub fn hints(&self) -> &'static [Hint] {
        const EMPTY: &[Hint] = &[Hint::own("esc", "close")];
        const OFFERING: &[Hint] = &[Hint::own("enter", "choose"), Hint::own("↑↓", "move"), Hint::own("esc", "close")];
        if self.entries.is_empty() { EMPTY } else { OFFERING }
    }

    /// Whether the menu that shows takes `key`, as the keys line names it, from the box and the page.
    pub fn takes(&self, key: &str) -> bool {
        key == "esc" || !self.entries.is_empty() && ["enter", "tab", "↑↓"].contains(&key)
    }
}

/// The `$` menu's entries, the skills that match `query`, as T3 Code ranks them, or every skill where nothing is typed.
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

/// How well `skill` matches `query`, lowercased, lower being better, as T3 Code scores a skill: by its name, then by
/// what it does.
fn skill_score(skill: &Skill, query: &str) -> Option<u32> {
    let name = matching(&skill.name.to_lowercase(), query, [0, 2, 4, 6], Some(100), &['-', '_', '/']);
    let description = skill.description.as_deref().unwrap_or_default().to_lowercase();
    let description = matching(&description, query, [30, 32, 34, 36], None, &[' ', '-', '_', '/']);
    name.into_iter().chain(description).min()
}

/// How well `value` matches `query`, both lowercased, lower being better, from the bases for a match that is whole, at
/// its start, at the start of a word after one of `marks`, and anywhere, and for one of the query's characters in
/// order but apart, if `apart` is given; the further in and the longer the value, the worse.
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

/// A Markdown link to `path`, as T3 Code's composer mentions a file: its name, with what Markdown would read as markup
/// escaped, and the path, with what would end or bend the link written as `%` and its code.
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

    /// The agent reads the file mentioned from the link's destination, so a path with spaces or brackets in it must
    /// come through whole, whatever its name shows as.
    #[test]
    fn a_file_is_mentioned_as_a_link_its_name_escaped_and_its_path_kept_whole() {
        assert_eq!(link("src/my_file (1).rs"), "[my\\_file (1).rs](src/my_file%20%281%29.rs)");
    }
}
