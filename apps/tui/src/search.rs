use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOpen, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Ask, Context, Feature};
use crate::fit::{columns, cut_end, folder_as_shown, one_line};
use crate::frame::Room;
use crate::keys_line::KeysLine;
use crate::list::{OnMachine, PickableProject, branch_shown};
use crate::settings;
use crate::theme::Themed;
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::data::{
    self, FoundMessage, FoundThread, Head, HintField, ItemId, MarkedSpan, ThreadId, WHOLE_WORD, fold_search_query,
    match_class, score_search_terms, score_thread,
};
use lithium_client::group::GroupKey;
use lithium_client::keys::{self, Command, CommandPlace, Hint, Keys, entry_of};
use lithium_client::link::DROPPED;
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::search::SearchResponse;
use opentui::input::KeyEvent;
use opentui::layout::Length;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use std::time::Duration;

pub const PAUSE: Duration = Duration::from_millis(120);

const RECENT: usize = 12;

/// Matches `STATE_COLUMNS` in the thread list.
const STATE_COLUMNS: usize = 9;

const TITLE_LEAST: usize = 12;

const THREAD_LIMIT: usize = 20;
const SECONDARY_LIMIT: usize = 3;

const PALETTE_ASKS: &str = "Search commands, projects, and threads. Type > for actions.";
const KEYS_ASK: &str = "Search keys...";

const ACTIONS_ONLY: char = '>';

const KEYS: &[Hint] = &[Hint::own("enter", "open"), Hint::own("esc", "back"), Hint::own("↑↓", "choose")];

const KEYS_VIEW_KEYS: &[Hint] = &[Hint::own("esc", "back"), Hint::own("↑↓", "move")];

const KEY_MOST: usize = 20;

pub struct KeyEntry {
    pub does: String,
    pub key: Option<String>,
    pub place: String,
    pub words: Vec<&'static str>,
}

impl KeyEntry {
    /// `query` must already be in lower case.
    fn matches(&self, query: &str) -> bool {
        let found = |text: &str| text.to_lowercase().contains(query);
        let key = self.key.as_deref().unwrap_or(UNASSIGNED);
        found(&self.does) || found(key) || found(&self.place) || self.words.iter().any(|word| found(word))
    }
}

const UNASSIGNED: &str = "unassigned";

pub type Section = (&'static str, Vec<KeyEntry>);

/// Where the keys view was asked for: what to call it, and the keys it had of its own, which no command names.
pub struct KeysOrigin {
    pub heading: &'static str,
    /// Including those the keys line had no room for.
    pub own: Vec<Hint>,
}

const PLACES: [(CommandPlace, &str); 4] = [
    (CommandPlace::Anywhere, "Anywhere but the terminal"),
    (CommandPlace::Page, "On a thread's page"),
    (CommandPlace::PageOrList, "On the page and in the list"),
    (CommandPlace::List, "In the projects list"),
];

pub fn capitalized(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}

/// The keys of where the view was asked for, then every command's, by where it works.
fn keys_listed(from: &KeysOrigin, bindings: &Keys) -> Vec<Section> {
    let listed = |entry: &'static keys::CommandEntry| {
        let row = move |bound: Option<keys::BoundKey>| {
            let (key, when) = bound.map(|bound| (bound.key, bound.when)).unzip();
            KeyEntry {
                does: entry.title.to_owned(),
                key,
                place: when.flatten().map(|when| format!("when {when}")).unwrap_or_default(),
                words: [entry.hint, entry.name].into_iter().chain(entry.keywords.iter().copied()).collect(),
            }
        };
        // Every key bound to it, even one that runs something else where that works now.
        let bounds = bindings.bounds(entry.command, |_| false);
        match bounds.is_empty() {
            true => vec![row(None)],
            false => bounds.into_iter().map(|bound| row(Some(bound))).collect(),
        }
    };
    let own = from.own.iter().map(|hint| KeyEntry {
        does: capitalized(hint.does),
        key: Some(hint.key.to_string()),
        place: String::new(),
        words: Vec::new(),
    });
    let mut sections = vec![(from.heading, own.collect())];
    let (navigation, other): (Vec<_>, Vec<_>) =
        keys::COMMANDS.iter().partition(|entry| entry.name.starts_with("navigation."));
    sections.push(("Navigation", navigation.into_iter().flat_map(listed).collect()));
    for (place, heading) in PLACES {
        let commands = other.iter().copied().filter(|entry| entry.place == place);
        sections.push((heading, commands.flat_map(listed).collect()));
    }
    sections
}

pub struct OfferedCommand {
    pub command: Command,
    pub title: &'static str,
    pub key: Option<String>,
    pub slash: Option<&'static str>,
    pub target: Option<String>,
    pub unavailable: Option<&'static str>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SearchChoice {
    Run(Command),
    Settings(settings::Section),
    Project(GroupKey),
    Open(ThreadAt),
    Find { thread: ThreadId, item: ItemId, find: String },
    Back,
}

struct SearchResults {
    /// Folded as [`fold_search_query`] folds it, so results for an unrelated query drop out while the new one runs.
    query: String,
    threads: Vec<FoundThread>,
    messages: Vec<FoundMessage>,
}

#[derive(Clone)]
enum Choice {
    Command(usize),
    Section(settings::Section),
    Project(Box<PickableProject>),
    Thread(ThreadAt, Option<data::Hint>),
    Message(FoundMessage),
    Key(usize, usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChoiceKey {
    Command(Command),
    Section(settings::Section),
    Project(GroupKey),
    Thread(ThreadAt),
    Message(ThreadId, ItemId),
    Key(usize, usize),
}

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
    pub named: KeysLine,
    listed: Option<Vec<Section>>,
    asked: Option<(Ticket, String)>,
    answer: Option<SearchResults>,
    /// Counts each change of what is typed, so that only the last one sends once typing pauses.
    typed: u64,
    said: Option<String>,
    shown: Option<ThreadId>,
    offered: Vec<OfferedCommand>,
    settings: bool,
    chosen: Option<ChoiceKey>,
    window: Window<ChoiceKey>,
    home: Option<String>,
    room: Room,
    /// While the keys view shows.
    keys_from: Option<KeysOrigin>,
}

impl Search {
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
            keys_from: None,
        }
    }

    pub fn show(&mut self, shown: Option<ThreadId>, offered: Vec<OfferedCommand>, settings: bool) {
        self.shown = shown;
        (self.offered, self.settings) = (offered, settings);
        self.listed = None;
        self.input.placeholder(PALETTE_ASKS);
        self.shown_anew();
    }

    pub fn compact_availability(&mut self, unavailable: Option<&'static str>) -> bool {
        let Some(compact) = self.offered.iter_mut().find(|row| row.command == Command::Compact) else { return false };
        compact.unavailable == Some(crate::slash::CHECKING)
            && std::mem::replace(&mut compact.unavailable, unavailable) != unavailable
    }

    pub fn show_keys(&mut self, from: KeysOrigin, bindings: &Keys) {
        self.listed = Some(keys_listed(&from, bindings));
        self.keys_from = Some(from);
        self.input.placeholder(KEYS_ASK);
        self.shown_anew();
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

    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.input.on_change(move |cx, _| typed(cx));
    }

    pub fn typed(&mut self, cx: &mut dyn Context) -> u64 {
        self.said = None;
        self.chosen = None;
        self.window.to_first();
        self.typed += 1;
        if let Some((asked, _)) = self.asked.take() {
            cx.stop_hearing(asked);
        }
        let current = self.current_query();
        let related = |kept: &str| current.starts_with(kept) || kept.starts_with(&current);
        // Kept while the text narrows or widens what they answered, so that rows do not blink out at each key.
        if current.is_empty() || self.answer.as_ref().is_some_and(|answer| !related(&answer.query)) {
            self.answer = None;
        }
        self.typed
    }

    fn current_query(&self) -> String {
        let typed = self.input.value();
        match typed.strip_prefix(ACTIONS_ONLY) {
            Some(_) => String::new(),
            None => fold_search_query(&typed),
        }
    }

    /// Asks the page's daemon what matches, once the typing has paused.
    pub fn due(&mut self, typed: u64, cx: &mut dyn DialogSurroundings) {
        if typed != self.typed {
            return;
        }
        if let Some((replaced, _)) = self.asked.take() {
            cx.stop_hearing(replaced);
        }
        let query = self.input.value();
        // Looking up provider commands can launch the adapter. Only do it for a matching search.
        if self.listed.is_none()
            && !query.trim().is_empty()
            && let Some(at) = self
                .offered
                .iter()
                .position(|row| row.command == Command::Compact && row.unavailable == Some(crate::slash::CHECKING))
            && self
                .choices(&cx.list().on(cx.on()))
                .iter()
                .any(|choice| matches!(choice, Choice::Command(row) if *row == at))
            && let Some(thread) = cx.model().thread_shown()
            && let Some(agent) = cx.model().agent()
        {
            let at = lithium_client::machine::FolderAt { machine: cx.on(), folder: thread.folder.clone() };
            cx.daemons().ask_commands(at, agent);
        }
        if query.trim().is_empty() || query.starts_with(ACTIONS_ONLY) || self.listed.is_some() {
            self.answer = None;
            return;
        }
        let folded = fold_search_query(&query);
        let on = cx.model().on();
        let ticket = cx.model().up(on).then(|| cx.daemons().search(on, query).ok()).flatten();
        match ticket {
            Some(ticket) => {
                self.asked = Some((ticket, folded));
                cx.hear(ticket);
            }
            None => self.said = Some("Not searched, as the daemon cannot be reached.".to_owned()),
        }
    }

    pub fn tell(&mut self, said: String) {
        self.said = Some(said);
    }

    pub fn key(&mut self, key: &KeyEvent, list: &OnMachine, back: bool) -> Option<Option<SearchChoice>> {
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
            () if key.matches("escape") || back => Some(SearchChoice::Back),
            () if key.matches("enter") => match at.and_then(|at| choices.get(at)) {
                Some(Choice::Command(at)) => {
                    let action = &self.offered[*at];
                    action.unavailable.is_none().then_some(SearchChoice::Run(action.command))
                }
                Some(Choice::Section(section)) => Some(SearchChoice::Settings(*section)),
                Some(Choice::Project(project)) => Some(SearchChoice::Project(project.key)),
                Some(Choice::Thread(thread, _)) => Some(SearchChoice::Open(*thread)),
                Some(Choice::Message(found)) => {
                    let find = found.find.clone();
                    Some(SearchChoice::Find { thread: found.thread, item: found.item, find })
                }
                Some(Choice::Key(..)) | None => None,
            },
            () => return None,
        };
        Some(chosen)
    }

    fn choice_key(&self, choice: &Choice) -> ChoiceKey {
        match choice {
            Choice::Command(at) => ChoiceKey::Command(self.offered[*at].command),
            Choice::Section(section) => ChoiceKey::Section(*section),
            Choice::Project(project) => ChoiceKey::Project(project.key),
            Choice::Thread(thread, _) => ChoiceKey::Thread(*thread),
            Choice::Message(found) => ChoiceKey::Message(found.thread, found.item),
            Choice::Key(section, at) => ChoiceKey::Key(*section, *at),
        }
    }

    fn keys_matching(&self, listed: &[Section]) -> Vec<(&'static str, Vec<Choice>)> {
        let query = self.input.value().trim().to_lowercase();
        let sections = listed.iter().enumerate().map(|(section, (heading, keys))| {
            let matching = keys.iter().enumerate().filter(|(_, key)| key.matches(&query));
            (*heading, matching.map(|(at, _)| Choice::Key(section, at)).collect())
        });
        sections.collect()
    }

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
            let mut actions: Vec<_> = self
                .offered
                .iter()
                .enumerate()
                .filter(|(_, action)| action.unavailable.is_none())
                .map(|(at, _)| Choice::Command(at))
                .collect();
            if actions_only {
                return vec![("Actions", actions)];
            }
            let mut recent: Vec<ThreadId> =
                list.listed().map(|summary| summary.id).filter(|id| Some(*id) != self.shown).collect();
            recent.sort_unstable_by_key(|id| std::cmp::Reverse(id.0));
            if recent.is_empty() {
                return vec![("Actions", actions)];
            }
            let more = actions.split_off(actions.len().min(SECONDARY_LIMIT));
            recent.truncate(RECENT);
            let recent = recent.into_iter().map(|id| Choice::Thread(list.at(id), None)).collect();
            return vec![("Actions", actions), ("Recent Threads", recent), ("More Actions", more)];
        }
        let terms = |choice: Choice, terms: &[&str], typos: bool| {
            let matched = score_search_terms(&query, terms, typos)?;
            let (quality, group, strong) = (matched.quality, matched.group_quality, matched.strong);
            Some((choice, Rank { quality, group, strong, whole: quality >= WHOLE_WORD }))
        };
        let actions = |typos: bool, unavailable: bool| -> Vec<(Choice, Rank)> {
            let offered = self.offered.iter().enumerate();
            let matched = offered.filter_map(|(at, offered)| {
                if offered.unavailable.is_some() != unavailable {
                    return None;
                }
                if let Some(prefix) = query.strip_prefix('/') {
                    let slash = crate::slash::OWN
                        .iter()
                        .find(|own| own.command == offered.command && own.name.starts_with(prefix))?;
                    return terms(Choice::Command(at), &[&format!("/{}", slash.name)], false);
                }
                let entry = entry_of(offered.command);
                let named = [offered.title, entry.hint, entry.name]
                    .into_iter()
                    .chain(offered.slash)
                    .chain(entry.keywords.iter().copied());
                terms(Choice::Command(at), &named.collect::<Vec<_>>(), typos)
            });
            let sections = settings::Section::all().filter(|_| self.settings && !unavailable).filter_map(|section| {
                let named = [section.name()].into_iter().chain(section.words().iter().copied());
                terms(Choice::Section(section), &named.collect::<Vec<_>>(), typos)
            });
            matched.chain(sections).collect()
        };
        let projects = |typos: bool| -> Vec<(Choice, Rank)> {
            let matched = list.pickable().into_iter().filter_map(|project| {
                let names = project.names.clone();
                let named: Vec<&str> = names.iter().map(String::as_str).collect();
                terms(Choice::Project(Box::new(project)), &named, typos)
            });
            matched.collect()
        };
        // Matched here again, though the daemon found them, so that every group ranks by one measure and a thread found
        // for earlier typing drops out once it no longer matches.
        let found: &[FoundThread] = self.answer.as_ref().map_or(&[], |answer| &answer.threads);
        let threads = |typos: bool| -> Vec<(Choice, Rank)> {
            let matched = found.iter().filter_map(|found| {
                let summary = list.summary(found.thread)?;
                let branch = match &summary.head {
                    Some(Head::Branch(branch)) => Some(branch.as_str()),
                    _ => None,
                };
                let project = list.project_title(summary.project);
                let matched = score_thread(&query, &summary.title, branch, project.as_deref(), typos)?;
                let group = if Some(found.thread) == self.shown { 0.0 } else { matched.quality };
                let rank = Rank { quality: matched.quality, group, strong: matched.strong, whole: matched.whole_words };
                Some((Choice::Thread(list.at(found.thread), found.hint.clone()), rank))
            });
            // The list already has these titles. Searching other machines' messages would send them the query.
            let elsewhere =
                list.elsewhere().filter_map(|(at, thread)| terms(Choice::Thread(at, None), &[&thread.title], typos));
            matched.chain(elsewhere).collect()
        };
        let groups = |typos: bool| -> Vec<(&'static str, Vec<(Choice, Rank)>)> {
            match actions_only {
                true => vec![("Actions", actions(typos, false))],
                false => {
                    vec![("Actions", actions(typos, false)), ("Threads", threads(typos)), ("Projects", projects(typos))]
                }
            }
        };
        let mut matched = groups(false);
        // Typo matches are noise beside a match at a word's start.
        let typos = !matched.iter().flat_map(|(_, rows)| rows).any(|(_, rank)| rank.strong);
        if typos {
            matched = groups(true);
        }
        matched.retain(|(_, rows)| !rows.is_empty());
        let mut matched: Vec<_> = matched.into_iter().map(|(heading, rows)| (heading, ranked(rows))).collect();
        let best = |rows: &[(Choice, Rank)]| rows.iter().map(|(_, rank)| match_class(rank.group)).max();
        matched.sort_by_key(|(_, rows)| std::cmp::Reverse(best(rows)));
        let threads_match = matched.iter().any(|(heading, _)| *heading == "Threads");
        let is_shown = |choice: &Choice| matches!(choice, Choice::Thread(thread, _) if Some(*thread) == self.shown.map(|id| list.at(id)));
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
        if !actions_only {
            let shown: Vec<ThreadId> = sections
                .iter()
                .flat_map(|(_, rows)| rows)
                .filter_map(|choice| match choice {
                    Choice::Thread(at, _) if *at == list.at(at.id) => Some(at.id),
                    _ => None,
                })
                .collect();
            let messages = self.answer.iter().flat_map(|answer| &answer.messages);
            let messages =
                messages.filter(|found| list.summary(found.thread).is_some() && !shown.contains(&found.thread));
            let messages: Vec<Choice> = messages.cloned().map(Choice::Message).collect();
            if !messages.is_empty() {
                sections.push(("In messages", messages));
            }
        }
        let unavailable: Vec<_> = ranked(actions(typos, true)).into_iter().map(|(choice, _)| choice).collect();
        if !unavailable.is_empty() {
            sections.push(("Unavailable", unavailable));
        }
        sections
    }

    fn choices(&self, list: &OnMachine) -> Vec<Choice> {
        self.sections(list).into_iter().flat_map(|(_, choices)| choices).collect()
    }

    fn at(&self, choices: &[Choice]) -> Option<usize> {
        match self.chosen {
            Some(chosen) => choices.iter().position(|choice| self.choice_key(choice) == chosen),
            None => (!choices.is_empty()).then_some(0),
        }
    }

    pub fn draw(&mut self, app: &App, list: &OnMachine, down: Option<&str>) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, Some(&self.status), &self.keys);
        self.notice.fg(theme.error);
        self.input.in_theme(&theme);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let title = if self.listed.is_some() { "Keys" } else { "Search" };
        self.title.set_text(cut_end(app, title, inside));
        let sections = self.sections(list);
        let choices: Vec<Choice> = sections.iter().flat_map(|(_, choices)| choices.iter().cloned()).collect();
        let selected = self.at(&choices).map(|at| &choices[at]);
        let chosen = selected.map(|choice| self.choice_key(choice));
        let target = match selected {
            Some(Choice::Command(at)) => self.offered[*at].target.as_deref(),
            _ => None,
        };
        let status = one_line(app, down.or(target).unwrap_or_default());
        self.status.set_text(cut_end(app, &status, inside.saturating_sub(columns(app, title) + 1)));
        let said = self.said.clone().unwrap_or_default();
        self.notice.visible(!said.is_empty()).set_text(cut_end(app, &one_line(app, &said), inside));
        let keys = match self.listed {
            Some(_) => self.named.beside(app, KEYS_VIEW_KEYS, usize::from(width)),
            None => {
                let blocked = matches!(selected, Some(Choice::Command(at)) if self.offered[*at].unavailable.is_some());
                let hints = if blocked { &KEYS[1..] } else { KEYS };
                self.named.row(app, hints.to_vec(), usize::from(width))
            }
        };
        self.keys.set_text(keys);
        // The bar, the row typed in, the keys, and the notice while it shows.
        let room = usize::from(height).saturating_sub(2 + self.named.rows() + usize::from(!said.is_empty()));
        // Keep the centered keys panel and its input in place as the results narrow.
        self.rows.height(if self.listed.is_some() { room.into() } else { Length::Auto });
        self.rows.clear();
        let mut lines: Vec<(View, bool, Option<ChoiceKey>)> = Vec::new();
        for (heading, choices) in sections.iter().filter(|(_, choices)| !choices.is_empty()) {
            lines.push((View::new(app).height(1), false, None));
            let heading = Text::new(app, cut_end(app, heading, inside)).bold().padding_x(1);
            lines.push((View::new(app).row().child(&heading.wrap(WrapMode::None)), false, None));
            for choice in choices {
                let key = self.choice_key(choice);
                let chosen = Some(key) == chosen;
                let choice_lines = self.choice_lines(app, list, choice, chosen);
                let last = choice_lines.len().saturating_sub(1);
                for (at, line) in choice_lines.into_iter().enumerate() {
                    lines.push((line, chosen && at == last, Some(key)));
                }
            }
        }
        let actions_only = self.input.value().starts_with(ACTIONS_ONLY);
        let answered = self.answer.as_ref().is_some_and(|answer| answer.query == self.current_query());
        if lines.is_empty() && (answered || actions_only || self.listed.is_some()) {
            let said = match (&self.listed, actions_only) {
                (Some(_), _) => "No keys match your search.",
                (None, true) => "No matching actions.",
                (None, false) => "No matching commands, projects, or threads.",
            };
            let none = Text::new(app, cut_end(app, said, inside)).fg(theme.muted).padding_x(1);
            self.rows.add(&none.wrap(WrapMode::None));
            return;
        }
        let last = lines.iter().position(|(_, last, _)| *last);
        let mark = chosen.zip(last).map(|(chosen, last)| (chosen, last.saturating_sub(1)..last + 1));
        let shown = self.window.show(lines.len(), room, mark);
        for (line, _, key) in &lines[shown] {
            if let Some(key) = key {
                self.window.row(line, *key);
            }
            self.rows.add(line);
        }
    }

    fn choice_lines(&self, app: &App, list: &OnMachine, choice: &Choice, chosen: bool) -> Vec<View> {
        let theme = app.theme();
        let inside = usize::from(self.room.width()).saturating_sub(2);
        let thread = match choice {
            Choice::Command(at) => {
                let offered = &self.offered[*at];
                let slash = offered.slash.map(|name| format!("/{name}"));
                let routes =
                    [slash.as_deref(), offered.key.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                let crowded = columns(app, &routes) + TITLE_LEAST + 4 > inside;
                let beside = if crowded { "" } else { &routes };
                let mut lines = vec![self.named_line(app, offered.title, beside, chosen)];
                let detail = offered.unavailable.or_else(|| (crowded && !routes.is_empty()).then_some(routes.as_str()));
                if let Some(detail) = detail {
                    let line = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
                    if chosen {
                        line.bg(theme.highlight_bg);
                    }
                    let text = cut_end(app, detail, inside.saturating_sub(2));
                    line.add(&Text::new(app, format!("  {text}")).fg(theme.muted).wrap(WrapMode::None));
                    lines.push(line);
                }
                return lines;
            }
            Choice::Section(section) => {
                return vec![self.named_line(app, &format!("Settings · {}", section.name()), "", chosen)];
            }
            Choice::Project(project) => {
                let folder = folder_as_shown(&project.folder, self.home.as_deref());
                let beside = [folder.as_str(), &project.on].into_iter().filter(|part| !part.is_empty());
                let beside = beside.collect::<Vec<_>>().join(" · ");
                return vec![self.named_line(app, &project.title, &beside, chosen)];
            }
            Choice::Key(section, at) => {
                let listed = self.listed.as_ref().and_then(|listed| listed.get(*section)?.1.get(*at));
                return listed.map(|listed| self.key_line(app, listed, chosen)).into_iter().collect();
            }
            Choice::Thread(thread, _) => *thread,
            Choice::Message(found) => list.at(found.thread),
        };
        let elsewhere = thread != list.at(thread.id);
        let list = list.on(thread.machine);
        let Some(summary) = list.summary(thread.id) else { return Vec::new() };
        let project = list.project_title(summary.project).map(|title| one_line(app, &title)).unwrap_or_default();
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
                let machine = if elsewhere { one_line(app, &list.name()) } else { String::new() };
                let parts = [
                    machine.as_str(),
                    project.as_str(),
                    branch.as_str(),
                    &one_line(app, crate::accounts::provider_name(&summary.agent)),
                ]
                .map(str::to_owned);
                let description = parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
                vec![Span::raw(indent), Span::raw(description).fg(theme.muted)]
            }
        };
        second.add(&Text::new(app, said).grow(1.0).wrap(WrapMode::None).truncate(true));
        vec![first, second]
    }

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

    fn key_line(&self, app: &App, listed: &KeyEntry, chosen: bool) -> View {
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

/// Control characters are dropped from each piece rather than from `text`, so the marks stay where they were made.
fn marked(text: &str, marks: &[MarkedSpan], theme: &Theme) -> Vec<Span<'static>> {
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

fn close(cx: &mut dyn DialogSurroundings) -> DialogOutcome {
    cx.close();
    DialogOutcome::Took
}

/// It owns no command, and hears what it searched for.
impl Feature for Search {
    fn heard(&mut self, _: &App, ticket: Ticket, _: Machine, answer: Answer, _: &mut dyn Context) {
        let Some((asked, query)) = self.asked.as_ref() else { return };
        if *asked != ticket {
            return;
        }
        let query = query.clone();
        match answer {
            Answer::Response(Response::Search(SearchResponse::Found { threads, messages })) => {
                self.asked = None;
                self.answer = Some(SearchResults { query, threads, messages });
            }
            Answer::Dropped => {
                self.asked = None;
                self.said = Some(format!("Not searched, as {DROPPED}."));
            }
            Answer::Response(_) => {}
        }
    }
}

impl Dialog for Search {
    fn view(&self) -> &View {
        &self.view
    }

    /// The keys view asks this of what it replaces, which is never itself or the palette.
    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here", Vec::new())
    }

    fn opened_by(&self) -> Option<Command> {
        Some(if self.listed.is_some() { Command::Keys } else { Command::Palette })
    }

    fn hide(&mut self) {
        self.view.visible(false);
        self.keys_from = None;
    }

    fn hidden(&mut self, _: &App, around: &mut dyn DialogSurroundings) {
        if let Some((asked, _)) = self.asked.take() {
            around.stop_hearing(asked);
        }
    }

    fn key(&mut self, _: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let on = around.on();
        let Some(chosen) = Search::key(self, key, &around.list().on(on), back) else { return DialogOutcome::Passed };
        let ask = match chosen {
            Some(SearchChoice::Back) => return close(around),
            Some(SearchChoice::Run(command)) => {
                around.close();
                Ask::Run(command)
            }
            Some(SearchChoice::Settings(section)) => {
                around.close();
                around.queue(Ask::Run(Command::Settings));
                Ask::OpenDialog(DialogOpen::Settings(section))
            }
            // The new thread being started holds its first message, so it keeps the page, as when the projects list is asked for.
            Some(SearchChoice::Open(_) | SearchChoice::Find { .. } | SearchChoice::Project(_)) if around.starting() => {
                return DialogOutcome::Took;
            }
            Some(SearchChoice::Project(project)) => Ask::ResumeProject(project),
            Some(SearchChoice::Open(thread)) => Ask::Found { thread, find: None },
            Some(SearchChoice::Find { thread, item, find }) => {
                Ask::Found { thread: ThreadAt::new(on, thread), find: Some((find, item)) }
            }
            None => return DialogOutcome::Took,
        };
        around.queue(ask);
        DialogOutcome::Took
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        self.chosen = Some(self.window.pointed(row)?);
        Some(PointerAction::enter())
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        // Listed anew, so that a key the keybindings file has just rebound is named as it is bound now.
        if let Some(from) = &self.keys_from {
            self.listed = Some(keys_listed(from, &around.bindings()));
        }
        Search::draw(self, app, &around.list().on(around.on()), around.down());
    }
}
