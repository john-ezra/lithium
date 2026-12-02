//! The searchable view, which lists one of two things. The keys view, which f1 or alt+k shows, and Settings'
//! Keybindings, lists every key: first the keys of the view it was opened over that are that view's own and no command,
//! then every command by where it works, the same wherever it was opened, as T3 Code's settings list its keybindings in
//! groups under a search; what is typed narrows it, and it only shows, so enter runs nothing.
//!
//! The command palette, which ctrl+k shows as a dialog over whatever shows, as T3 Code's does. With nothing typed it
//! lists under "Actions" every command that works where it was opened, with its key, and then, as "Recent Threads", the
//! threads started last but the thread shown. What is typed matches the commands, Settings' sections under "Actions",
//! as T3 Code's palette lists its settings, and the projects here, and is sent to the daemon once typing pauses, which
//! finds the threads whose title, branch, or project match and those whose messages do. The groups rank as T3 Code
//! ranks them: each by the best match in it, "Actions", "Threads", and "Projects" in that order where they match alike,
//! the others cut to their best few beside threads that match, the thread shown last among the threads, and "In
//! messages" last of all, each with the message where it matched. Typed after `>`, only the actions are matched. Enter
//! runs the command chosen, opens Settings at the section chosen, opens the project chosen at its latest thread, or
//! opens the thread chosen, at its match where a message matched, which find then looks for.

use crate::click::{Clicked, Clicks, Pointed};
use crate::dialog;
use crate::fit::{columns, cut_end, folder_as_shown, one_line};
use crate::frame::Room;
use crate::keys::{Command, Hint, entry_of};
use crate::keys_line::KeysLine;
use crate::list::{OnMachine, branch_shown};
use crate::settings;
use crate::theme::Themed;
use crate::window::Window;
use lithium_protocol::matching::{WHOLE_WORD, fold_search_query, match_class, score_search_terms, score_thread};
use lithium_protocol::{
    ClientMessage, FoundMessage, FoundThread, Head, HintField, ItemId, Marked, ProjectId, ThreadId,
};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use std::time::Duration;

/// How long typing pauses before what was typed is sent, as T3 Code waits to search messages.
pub const PAUSE: Duration = Duration::from_millis(120);

/// The most threads shown with nothing typed, as T3 Code's palette shows of its recent threads.
const RECENT: usize = 12;

/// The columns a thread's state takes, as the list gives it.
const STATE_COLUMNS: usize = 9;

/// The fewest columns a title is cut to before what is said beside it gives way to it.
const TITLE_LEAST: usize = 12;

/// The most threads found by title that show, and the most rows of another group that show beside them, as T3 Code's
/// palette shows.
const THREAD_LIMIT: usize = 20;
const SECONDARY_LIMIT: usize = 3;

/// What each view says to type while nothing is typed, the keys view as T3 Code's "Search keybindings".
const PALETTE_ASKS: &str = "Search commands, projects, and threads...";
const KEYS_ASK: &str = "Search keys...";

/// What, typed first, has only the commands matched, as T3 Code's palette has it.
const ACTIONS_ONLY: char = '>';

const KEYS: &[Hint] =
    &[Hint::own("enter", "open"), Hint::own("esc", "back"), Hint::own("↑↓", "choose"), Hint::own("ctrl+c", "quit")];

/// The keys view's own keys.
const KEYS_VIEW_KEYS: &[Hint] = &[Hint::own("esc", "back"), Hint::own("↑↓", "move"), Hint::own("ctrl+c", "quit")];

/// The most columns the keys view's column of keys takes.
const KEY_MOST: usize = 20;

/// A key the keys view lists.
pub struct Listed {
    /// What it does.
    pub does: String,
    /// The key that runs it now, or none where no key does, which the row then says, as T3 Code says Unassigned.
    pub key: Option<String>,
    /// What narrows where it works, beside the heading it is listed under.
    pub place: String,
    /// The other words it is found by.
    pub words: Vec<&'static str>,
}

impl Listed {
    /// Whether it matches `query`, in lower case: in what it does, its key, where it works, or its other words, as
    /// T3 Code's search of its keybindings matches a row.
    fn matches(&self, query: &str) -> bool {
        let found = |text: &str| text.to_lowercase().contains(query);
        let key = self.key.as_deref().unwrap_or(UNASSIGNED);
        found(&self.does) || found(key) || found(&self.place) || self.words.iter().any(|word| found(word))
    }
}

/// What the keys view says in place of the key of a command no key runs, as T3 Code does.
const UNASSIGNED: &str = "unassigned";

/// The keys the keys view lists under one heading.
pub type Section = (&'static str, Vec<Listed>);

/// A command the palette offers, named as it is where the palette was opened, with the key that runs it there.
pub struct Offered {
    pub command: Command,
    pub title: &'static str,
    pub key: Option<String>,
}

/// What the user chose in the palette.
#[derive(Debug, PartialEq, Eq)]
pub enum Chosen {
    /// The command, to run where the palette was opened.
    Run(Command),
    /// Settings, at the section.
    Settings(settings::Section),
    /// The project, at its latest thread that is neither settled nor archived, or else at a new thread.
    Project(ProjectId),
    Open(ThreadId),
    /// The thread `thread`, with find looking for `find` from the message `item`.
    Find {
        thread: ThreadId,
        item: ItemId,
        find: String,
    },
    Back,
}

/// What the daemon found for the request it answered.
struct Answer {
    threads: Vec<FoundThread>,
    messages: Vec<FoundMessage>,
}

/// A row that can be chosen: a command, by its place among those offered, a project, or a thread, by what matched of
/// it.
#[derive(Clone)]
enum Choice {
    Command(usize),
    Section(settings::Section),
    Project(ProjectId),
    /// A thread listed with nothing typed, or found by its title, or else by what `hint` says.
    Thread(ThreadId, Option<lithium_protocol::Hint>),
    Message(FoundMessage),
    /// A key the keys view lists, by its section and its place in it.
    Key(usize, usize),
}

/// What tells a row from every other while the rows change under it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ChoiceKey {
    Command(Command),
    Section(settings::Section),
    Project(ProjectId),
    Thread(ThreadId),
    Message(ThreadId, ItemId),
    Key(usize, usize),
}

/// How well a row matched what is typed, as T3 Code ranks its palette's rows: its quality, the quality its group ranks
/// by, which a match only in keywords, or the thread shown, holds down, whether a word matched at a word's start, and
/// whether every word matched whole.
#[derive(Clone, Copy)]
struct Rank {
    quality: f64,
    group: f64,
    strong: bool,
    whole: bool,
}

impl Rank {
    /// What rows sort by first: a word's start or better, then the class of the match, then a whole word's.
    fn order(&self) -> (u8, u8, bool) {
        let class = match_class(self.quality);
        (class.min(2), class, self.whole)
    }
}

/// `rows` best first, as T3 Code sorts a group's rows; rows that rank alike keep their order.
fn ranked(mut rows: Vec<(Choice, Rank)>) -> Vec<(Choice, Rank)> {
    rows.sort_by(|(_, one), (_, other)| other.order().cmp(&one.order()).then(other.quality.total_cmp(&one.quality)));
    rows
}

pub struct Search {
    pub view: View,
    title: Text,
    status: Text,
    input: Input,
    rows: View,
    notice: Text,
    keys: Text,
    /// What the palette's keys line names, which the keys view lists whole.
    pub named: KeysLine,
    /// The keys the view lists, while it is the keys view and not the palette.
    listed: Option<Vec<Section>>,
    /// The number of the last request sent, while it waits for its answer.
    asked: Option<u64>,
    requests: u64,
    /// The last answer to come to the request it answered, which shows until a later answer comes.
    answer: Option<Answer>,
    /// Counts each change of what is typed, so that only the last sends it once typing pauses.
    typed: u64,
    /// Why the search could not be made, until something is typed again.
    said: Option<String>,
    /// The thread the screen shows, which shows last among those found and not with nothing typed.
    shown: Option<ThreadId>,
    /// The commands that work where the palette was opened.
    offered: Vec<Offered>,
    /// Whether Settings opens where the palette was opened, and so whether what is typed finds its sections.
    settings: bool,
    /// The row chosen.
    chosen: Option<ChoiceKey>,
    /// Which of the lines show.
    window: Window<ChoiceKey>,
    /// The home directory, which a project's folder shows from as `~`.
    home: Option<String>,
    /// Where it draws.
    room: Room,
}

impl Search {
    /// A palette not shown, hidden, which shows folders in `home`, the home directory, from a `~`.
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks, home: Option<String>) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let input = Input::new(app).placeholder(PALETTE_ASKS).grow(1.0);
        let typing = View::new(app).row().padding_x(1).child(&input);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let notice = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let body = View::new(app).column().child(&typing).child(&rows).child(&notice);
        let view = dialog::content(app, &title, Some(&status), &body, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self {
            view,
            title,
            status,
            input,
            rows,
            notice,
            keys,
            named,
            listed: None,
            asked: None,
            requests: 0,
            answer: None,
            typed: 0,
            said: None,
            shown: None,
            offered: Vec::new(),
            settings: false,
            chosen: None,
            window,
            home,
            room: room.clone(),
        }
    }

    /// Shows the palette with nothing typed, offering the commands `offered`, and Settings' sections, to what is
    /// typed, if `settings`, for a screen that shows the thread `shown`, if it shows one, and gives it the keyboard.
    pub fn show(&mut self, shown: Option<ThreadId>, offered: Vec<Offered>, settings: bool) {
        self.shown = shown;
        (self.offered, self.settings) = (offered, settings);
        self.listed = None;
        self.input.placeholder(PALETTE_ASKS);
        self.shown_anew();
    }

    /// Shows the keys view with nothing typed, listing `listed`, and gives it the keyboard.
    pub fn show_keys(&mut self, listed: Vec<Section>) {
        self.listed = Some(listed);
        self.input.placeholder(KEYS_ASK);
        self.shown_anew();
    }

    /// Takes `listed` as what the keys view lists now, with what is typed in it as it is.
    pub fn list_keys(&mut self, listed: Vec<Section>) {
        self.listed = Some(listed);
    }

    fn shown_anew(&mut self) {
        self.input.set_value("");
        self.asked = None;
        self.answer = None;
        self.said = None;
        self.chosen = None;
        self.window.to_first();
        self.view.visible(true);
        self.input.focus();
    }

    pub fn hide(&mut self) {
        self.view.visible(false);
    }

    /// Has `typed` run whenever what is typed changes.
    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.input.on_change(move |cx, _| typed(cx));
    }

    /// Takes it that what is typed has changed, and says the number of the change, which [`Self::due`] is given once
    /// typing has paused for [`PAUSE`].
    pub fn typed(&mut self) -> u64 {
        self.said = None;
        self.typed += 1;
        self.typed
    }

    /// What to send the daemon for the change numbered `typed`, if it is still the last and something is typed: with
    /// nothing typed nothing is asked, and the recent threads show, and nothing is asked for what is typed after `>`,
    /// which only the commands match.
    pub fn due(&mut self, typed: u64) -> Option<ClientMessage> {
        if typed != self.typed {
            return None;
        }
        let query = self.input.value();
        if query.trim().is_empty() || query.starts_with(ACTIONS_ONLY) || self.listed.is_some() {
            self.asked = None;
            self.answer = None;
            return None;
        }
        self.requests += 1;
        self.asked = Some(self.requests);
        Some(ClientMessage::Search { query, request: self.requests })
    }

    /// Takes what the daemon found for the request numbered `request`, which shows if it answers the last.
    pub fn found(&mut self, request: u64, threads: &[FoundThread], messages: &[FoundMessage]) -> bool {
        if self.asked != Some(request) {
            return false;
        }
        self.asked = None;
        self.answer = Some(Answer { threads: threads.to_vec(), messages: messages.to_vec() });
        true
    }

    /// Takes it that the last request, if one waits for its answer, will not be answered, for `reason`.
    pub fn unanswered(&mut self, reason: &str) {
        if self.asked.take().is_some() {
            self.said = Some(format!("Not searched, as {reason}."));
        }
    }

    /// Says `said`, why something was not done, under the rows, until something is typed.
    pub fn tell(&mut self, said: String) {
        self.said = Some(said);
    }

    /// Acts on `key`, and says what the user chose by it, if anything: up and down move among the rows, enter chooses
    /// the one chosen, but a key the keys view lists, which it only shows, and escape, or the key that shows the
    /// view, which `back` says it is, goes back. Every other key is what is typed.
    pub fn key(&mut self, key: &KeyEvent, list: &OnMachine, back: bool) -> Option<Option<Chosen>> {
        let choices = self.choices(list);
        let at = self.at(&choices);
        let chosen = match () {
            () if key.matches("up") => {
                let before = at.and_then(|at| choices.get(at.checked_sub(1)?)).or(choices.first());
                self.chosen = before.map(|choice| self.choice_key(choice));
                None
            }
            () if key.matches("down") => {
                let next = at.map_or(0, |at| (at + 1).min(choices.len().saturating_sub(1)));
                self.chosen = choices.get(next).map(|choice| self.choice_key(choice));
                None
            }
            () if key.matches("escape") || back => Some(Chosen::Back),
            () if key.matches("enter") => match at.and_then(|at| choices.get(at)) {
                Some(Choice::Command(at)) => Some(Chosen::Run(self.offered[*at].command)),
                Some(Choice::Section(section)) => Some(Chosen::Settings(*section)),
                Some(Choice::Project(project)) => Some(Chosen::Project(*project)),
                Some(Choice::Thread(thread, _)) => Some(Chosen::Open(*thread)),
                Some(Choice::Message(found)) => {
                    let find = found.find.clone();
                    Some(Chosen::Find { thread: found.thread, item: found.item, find })
                }
                Some(Choice::Key(..)) | None => None,
            },
            () => return None,
        };
        Some(chosen)
    }

    /// Chooses `row`, if it is one of the rows drawn, as a click on it does, which then does what enter does there.
    pub fn point(&mut self, row: Clicked) -> Option<Pointed> {
        self.chosen = Some(self.window.pointed(row)?);
        Some(Pointed::enter())
    }

    /// What tells `choice` from every other row.
    fn choice_key(&self, choice: &Choice) -> ChoiceKey {
        match choice {
            Choice::Command(at) => ChoiceKey::Command(self.offered[*at].command),
            Choice::Section(section) => ChoiceKey::Section(*section),
            Choice::Project(project) => ChoiceKey::Project(*project),
            Choice::Thread(thread, _) => ChoiceKey::Thread(*thread),
            Choice::Message(found) => ChoiceKey::Message(found.thread, found.item),
            Choice::Key(section, at) => ChoiceKey::Key(*section, *at),
        }
    }

    /// The keys the keys view lists that what is typed matches, under their headings, in the order given.
    fn keys_matching(&self, listed: &[Section]) -> Vec<(&'static str, Vec<Choice>)> {
        let query = self.input.value().trim().to_lowercase();
        let sections = listed.iter().enumerate().map(|(section, (heading, keys))| {
            let matching = keys.iter().enumerate().filter(|(_, key)| key.matches(&query));
            (*heading, matching.map(|(at, _)| Choice::Key(section, at)).collect())
        });
        sections.collect()
    }

    /// The rows that can be chosen, as what is typed matches the commands offered, the projects and threads of `list`,
    /// and the messages of the last answer, under their headings in the order they show.
    fn sections(&self, list: &OnMachine) -> Vec<(&'static str, Vec<Choice>)> {
        if let Some(listed) = &self.listed {
            return self.keys_matching(listed);
        }
        let typed = self.input.value();
        let (actions_only, query) = match typed.strip_prefix(ACTIONS_ONLY) {
            Some(query) => (true, query),
            None => (false, typed.as_str()),
        };
        let query = fold_search_query(query);
        if query.is_empty() {
            let actions = (0..self.offered.len()).map(Choice::Command).collect();
            if actions_only {
                return vec![("Actions", actions)];
            }
            let mut recent: Vec<ThreadId> =
                list.listed().map(|summary| summary.id).filter(|id| Some(*id) != self.shown).collect();
            recent.sort_unstable_by_key(|id| std::cmp::Reverse(id.0));
            recent.truncate(RECENT);
            let recent = recent.into_iter().map(|id| Choice::Thread(id, None)).collect();
            return vec![("Actions", actions), ("Recent Threads", recent)];
        }
        let terms = |choice: Choice, terms: &[&str], typos: bool| {
            let matched = score_search_terms(&query, terms, typos)?;
            let (quality, group, strong) = (matched.quality, matched.group_quality, matched.strong);
            Some((choice, Rank { quality, group, strong, whole: quality >= WHOLE_WORD }))
        };
        let actions = |typos: bool| -> Vec<(Choice, Rank)> {
            let offered = self.offered.iter().enumerate();
            let matched = offered.filter_map(|(at, offered)| {
                let entry = entry_of(offered.command);
                let named = [offered.title, entry.hint].into_iter().chain(entry.keywords.iter().copied());
                terms(Choice::Command(at), &named.collect::<Vec<_>>(), typos)
            });
            // As T3 Code's palette lists its settings, only once something is typed.
            let sections = settings::Section::all().filter(|_| self.settings).filter_map(|section| {
                let named = [section.name()].into_iter().chain(section.words().iter().copied());
                terms(Choice::Section(section), &named.collect::<Vec<_>>(), typos)
            });
            matched.chain(sections).collect()
        };
        let projects = |typos: bool| -> Vec<(Choice, Rank)> {
            let projects = list.projects();
            let matched = projects.iter().filter_map(|project| {
                terms(Choice::Project(project.id), &[project.title.as_str(), project.folder.as_str()], typos)
            });
            matched.collect()
        };
        // The daemon finds the threads; each is matched here again, as T3 Code matches it, so that the groups rank by
        // one measure, and one found for what was typed before drops out once it no longer matches.
        let found: &[FoundThread] = self.answer.as_ref().map_or(&[], |answer| &answer.threads);
        let threads = |typos: bool| -> Vec<(Choice, Rank)> {
            let matched = found.iter().filter_map(|found| {
                let summary = list.summary(found.thread)?;
                let branch = match &summary.head {
                    Some(Head::Branch(branch)) => Some(branch.as_str()),
                    _ => None,
                };
                let project = list.project(summary.project).map(|project| project.title.as_str());
                let matched = score_thread(&query, &summary.title, branch, project, typos)?;
                // As T3 Code has the thread shown decide nothing of where its group ranks.
                let group = if Some(found.thread) == self.shown { 0.0 } else { matched.quality };
                let rank = Rank { quality: matched.quality, group, strong: matched.strong, whole: matched.whole_words };
                Some((Choice::Thread(found.thread, found.hint.clone()), rank))
            });
            matched.collect()
        };
        let groups = |typos: bool| -> Vec<(&'static str, Vec<(Choice, Rank)>)> {
            match actions_only {
                true => vec![("Actions", actions(typos))],
                false => vec![("Actions", actions(typos)), ("Threads", threads(typos)), ("Projects", projects(typos))],
            }
        };
        let mut matched = groups(false);
        // As T3 Code allows typos only where nothing matched at a word's start, beside which they are noise.
        if !matched.iter().flat_map(|(_, rows)| rows).any(|(_, rank)| rank.strong) {
            matched = groups(true);
        }
        matched.retain(|(_, rows)| !rows.is_empty());
        let mut matched: Vec<_> = matched.into_iter().map(|(heading, rows)| (heading, ranked(rows))).collect();
        let best = |rows: &[(Choice, Rank)]| rows.iter().map(|(_, rank)| match_class(rank.group)).max();
        matched.sort_by_key(|(_, rows)| std::cmp::Reverse(best(rows)));
        let threads_match = matched.iter().any(|(heading, _)| *heading == "Threads");
        let is_shown = |choice: &Choice| matches!(choice, Choice::Thread(thread, _) if Some(*thread) == self.shown);
        let mut sections: Vec<(&'static str, Vec<Choice>)> = matched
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
        if actions_only {
            return sections;
        }
        let shown: Vec<ThreadId> = sections
            .iter()
            .flat_map(|(_, rows)| rows)
            .filter_map(|choice| match choice {
                Choice::Thread(thread, _) => Some(*thread),
                _ => None,
            })
            .collect();
        let messages = self.answer.iter().flat_map(|answer| &answer.messages);
        let messages = messages.filter(|found| list.summary(found.thread).is_some() && !shown.contains(&found.thread));
        let messages: Vec<Choice> = messages.cloned().map(Choice::Message).collect();
        if !messages.is_empty() {
            sections.push(("In messages", messages));
        }
        sections
    }

    fn choices(&self, list: &OnMachine) -> Vec<Choice> {
        self.sections(list).into_iter().flat_map(|(_, choices)| choices).collect()
    }

    /// Where the row chosen is among `choices`, which is the first where none is chosen or the one chosen is gone.
    fn at(&self, choices: &[Choice]) -> Option<usize> {
        let chosen = self.chosen.and_then(|chosen| choices.iter().position(|choice| self.choice_key(choice) == chosen));
        chosen.or((!choices.is_empty()).then_some(0))
    }

    /// Draws the palette as it stands, with `list` for what each thread found is, saying the link is `down` while it
    /// is.
    pub fn draw(&mut self, app: &App, list: &OnMachine, down: Option<&str>) {
        let theme = app.theme();
        dialog::dress(app, &self.title, Some(&self.status), &self.keys);
        self.notice.fg(theme.error);
        self.input.in_theme(&theme);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let title = if self.listed.is_some() { "Keys" } else { "Search" };
        self.title.set_text(cut_end(app, title, inside));
        let status = down.unwrap_or_default();
        let fits = columns(app, title) + 1 + columns(app, status) <= inside;
        self.status.set_text(if fits { status } else { "" });
        let said = self.said.clone().unwrap_or_default();
        self.notice.visible(!said.is_empty()).set_text(cut_end(app, &one_line(app, &said), inside));
        let keys = match self.listed {
            Some(_) => self.named.beside(app, KEYS_VIEW_KEYS, usize::from(width)),
            None => self.named.row(app, KEYS.to_vec(), usize::from(width)),
        };
        self.keys.set_text(keys);
        let sections = self.sections(list);
        let choices: Vec<Choice> = sections.iter().flat_map(|(_, choices)| choices.iter().cloned()).collect();
        let at = self.at(&choices);
        self.chosen = at.map(|at| self.choice_key(&choices[at]));
        // The bar, the row typed in, the keys, and the notice while it shows.
        let room = usize::from(height).saturating_sub(2 + self.named.rows() + usize::from(!said.is_empty()));
        self.rows.clear();
        let mut lines: Vec<(View, bool, Option<ChoiceKey>)> = Vec::new();
        for (heading, choices) in sections.iter().filter(|(_, choices)| !choices.is_empty()) {
            // Each section a row apart from what is above it, the first from the row typed in.
            lines.push((View::new(app).height(1), false, None));
            let heading = Text::new(app, cut_end(app, heading, inside)).bold().padding_x(1);
            lines.push((View::new(app).row().child(&heading.wrap(WrapMode::None)), false, None));
            for choice in choices {
                let key = self.choice_key(choice);
                let chosen = Some(&key) == self.chosen.as_ref();
                let choice_lines = self.choice_lines(app, list, choice, chosen);
                let last = choice_lines.len().saturating_sub(1);
                for (at, line) in choice_lines.into_iter().enumerate() {
                    lines.push((line, chosen && at == last, Some(key)));
                }
            }
        }
        // Said once the search is done, as T3 Code says it: here once the daemon has answered, or where it is not asked.
        let actions_only = self.input.value().starts_with(ACTIONS_ONLY);
        if lines.is_empty() && (self.answer.is_some() || actions_only || self.listed.is_some()) {
            let said = match (&self.listed, actions_only) {
                (Some(_), _) => "No keys match your search.",
                (None, true) => "No matching actions.",
                (None, false) => "No matching commands, projects, or threads.",
            };
            let none = Text::new(app, cut_end(app, said, inside)).fg(theme.muted).padding_x(1);
            self.rows.add(&none.wrap(WrapMode::None));
            return;
        }
        // The last line of the row chosen is the last that must show, and the line before it shows where it fits.
        let last = lines.iter().position(|(_, last, _)| *last);
        let mark = self.chosen.zip(last).map(|(chosen, last)| (chosen, last.saturating_sub(1)..last + 1));
        let shown = self.window.show(lines.len(), room, mark);
        for (line, _, key) in &lines[shown] {
            if let Some(key) = key {
                self.window.row(line, *key);
            }
            self.rows.add(line);
        }
    }

    /// The lines of the row of `choice`: of a command, its title and its key; of a project, its title and its folder;
    /// and of a thread, where it stands and its title, and under them the message that matched, or why it matched, or
    /// else its project and its branch.
    fn choice_lines(&self, app: &App, list: &OnMachine, choice: &Choice, chosen: bool) -> Vec<View> {
        let theme = app.theme();
        let inside = usize::from(self.room.width()).saturating_sub(2);
        let thread = match choice {
            Choice::Command(at) => {
                let offered = &self.offered[*at];
                return vec![self.named_line(app, offered.title, offered.key.as_deref().unwrap_or_default(), chosen)];
            }
            Choice::Section(section) => {
                return vec![self.named_line(app, &format!("Settings · {}", section.name()), "", chosen)];
            }
            Choice::Project(project) => {
                let Some(project) = list.project(*project) else { return Vec::new() };
                let folder = folder_as_shown(&project.folder, self.home.as_deref());
                return vec![self.named_line(app, &project.title, &folder, chosen)];
            }
            Choice::Key(section, at) => {
                let listed = self.listed.as_ref().and_then(|listed| listed.get(*section)?.1.get(*at));
                return listed.map(|listed| self.key_line(app, listed, chosen)).into_iter().collect();
            }
            Choice::Thread(thread, _) => *thread,
            Choice::Message(found) => found.thread,
        };
        let Some(summary) = list.summary(thread) else { return Vec::new() };
        let project = list.project(summary.project).map(|project| one_line(app, &project.title)).unwrap_or_default();
        let branch = branch_shown(app, summary.head.as_ref(), summary.worktree);
        let line = || {
            let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            if chosen {
                view.bg(theme.highlight_bg);
            }
            view
        };
        let (first, second) = (line(), line());
        first.add(&Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None));
        let (word, color) = list.row_word(summary, &theme);
        first.add(&Text::new(app, word).fg(color).width(STATE_COLUMNS as u16).wrap(WrapMode::None));
        // As T3 Code names beside the title the project of a row whose second line says what matched, but where that
        // is the project.
        let context = match choice {
            Choice::Thread(_, Some(hint)) if hint.field != HintField::Project => project.clone(),
            Choice::Message(_) => project.clone(),
            _ => String::new(),
        };
        let mut room = inside.saturating_sub(2 + STATE_COLUMNS);
        let shows_context = !context.is_empty() && room >= TITLE_LEAST + 2 + columns(app, &context);
        if shows_context {
            room -= 2 + columns(app, &context);
        }
        let title: Span<'static> = match one_line(app, &summary.title) {
            title if title.is_empty() => cut_end(app, "new thread", room).fg(theme.muted),
            title => cut_end(app, &title, room).into(),
        };
        first.add(&Text::new(app, vec![title]).grow(1.0).wrap(WrapMode::None));
        if shows_context {
            first.add(&Text::new(app, format!("  {context}")).fg(theme.muted).wrap(WrapMode::None));
        }
        let indent = " ".repeat(2 + STATE_COLUMNS);
        let said: Vec<Span<'static>> = match choice {
            Choice::Message(found) => {
                let (who, color) = if found.user { ("You: ", theme.accent) } else { ("Agent: ", theme.success) };
                let marked = marked(&found.snippet, &found.marks, &theme);
                [Span::raw(indent), Span::raw(who).fg(color)].into_iter().chain(marked).collect()
            }
            Choice::Thread(_, Some(hint)) => {
                let field = match hint.field {
                    HintField::Branch => "Branch: ",
                    HintField::Project => "Project: ",
                };
                let marked = marked(&hint.text, &hint.marks, &theme);
                [Span::raw(indent), Span::raw(field).fg(theme.muted)].into_iter().chain(marked).collect()
            }
            _ => {
                let parts = [project.as_str(), branch.as_str(), &one_line(app, &summary.agent)].map(str::to_owned);
                let description = parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
                vec![Span::raw(indent), Span::raw(description).fg(theme.muted)]
            }
        };
        second.add(&Text::new(app, said).grow(1.0).wrap(WrapMode::None).truncate(true));
        vec![first, second]
    }

    /// The one line of a row named `name`, with `beside` muted at its right, which gives way to the name.
    fn named_line(&self, app: &App, name: &str, beside: &str, chosen: bool) -> View {
        let theme = app.theme();
        let inside = usize::from(self.room.width()).saturating_sub(2);
        let room = inside.saturating_sub(2);
        let beside = cut_end(app, &one_line(app, beside), room.saturating_sub(TITLE_LEAST + 2));
        let name_room = if beside.is_empty() { room } else { room.saturating_sub(2 + columns(app, &beside)) };
        let line = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
        if chosen {
            line.bg(theme.highlight_bg);
        }
        line.add(&Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None));
        line.add(&Text::new(app, cut_end(app, &one_line(app, name), name_room)).grow(1.0).wrap(WrapMode::None));
        if !beside.is_empty() {
            line.add(&Text::new(app, format!("  {beside}")).fg(theme.muted).shrink(0.0).wrap(WrapMode::None));
        }
        line
    }

    /// The one line of a key the keys view lists: its key, in a column as wide as the widest listed needs, what it
    /// does, and muted at its right where it works, which gives way to what it does.
    fn key_line(&self, app: &App, listed: &Listed, chosen: bool) -> View {
        let theme = app.theme();
        let room = usize::from(self.room.width()).saturating_sub(4);
        let keys = self.listed.iter().flatten().flat_map(|(_, keys)| keys);
        let widest = keys.map(|listed| columns(app, listed.key.as_deref().unwrap_or(UNASSIGNED))).max();
        let column = widest.unwrap_or(0).min(KEY_MOST).min(room / 2);
        let line = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
        if chosen {
            line.bg(theme.highlight_bg);
        }
        line.add(&Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None));
        let key = match &listed.key {
            Some(key) => Text::new(app, cut_end(app, key, column)).fg(theme.accent),
            None => Text::new(app, cut_end(app, UNASSIGNED, column)).fg(theme.muted),
        };
        line.add(&key.width(u16::try_from(column + 2).unwrap_or(u16::MAX)).shrink(0.0).wrap(WrapMode::None));
        let room = room.saturating_sub(column + 2);
        let place = cut_end(app, &listed.place, room.saturating_sub(TITLE_LEAST + 2));
        let does_room = if place.is_empty() { room } else { room.saturating_sub(2 + columns(app, &place)) };
        line.add(&Text::new(app, cut_end(app, &listed.does, does_room)).grow(1.0).wrap(WrapMode::None));
        if !place.is_empty() {
            line.add(&Text::new(app, format!("  {place}")).fg(theme.muted).shrink(0.0).wrap(WrapMode::None));
        }
        line
    }
}

/// `text`, from outside and on one line, muted, with what `marks` mark in it as T3 Code marks a match: in the
/// text's own color, bold. Its control characters show nothing, as a terminal leaves them, which keeps the marks
/// where they were made.
fn marked(text: &str, marks: &[Marked], theme: &Theme) -> Vec<Span<'static>> {
    let characters: Vec<char> = text.chars().collect();
    let piece = |from: usize, to: usize| -> String {
        characters[from..to].iter().filter(|character| !character.is_control()).collect()
    };
    let mut spans = Vec::new();
    let mut from = 0;
    for mark in marks {
        let (start, end) = (mark.start as usize, (mark.end as usize).min(characters.len()));
        if start < from || start >= end {
            continue;
        }
        spans.push(Span::raw(piece(from, start)).fg(theme.muted));
        spans.push(Span::raw(piece(start, end)).fg(theme.foreground).bold());
        from = end;
    }
    spans.push(Span::raw(piece(from, characters.len())).fg(theme.muted));
    spans
}
