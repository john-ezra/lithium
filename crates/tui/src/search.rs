//! The search of the daemon's threads, which ctrl+k shows in place of whatever shows, as T3 Code's command palette
//! searches its threads: what is typed is sent to the daemon once typing pauses, and the threads it finds show as it
//! ranks them, those whose title, branch, or project matched under "Threads", the thread shown last among them, and
//! then those whose messages matched under "In messages", each with the message where it matched. With nothing typed
//! the threads started last show, as "Recent Threads", but the thread shown. Enter opens the thread chosen, at its
//! match where a message matched, which find then looks for.

use crate::fit::{columns, cut_end, fitted, one_line};
use crate::list::{OnMachine, branch_shown, state_word};
use nullcode_protocol::{ClientMessage, FoundMessage, FoundThread, HintField, ItemId, Marked, ThreadId};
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

const KEYS: &[&str] = &["enter open", "esc back", "↑↓ choose", "ctrl+c quit"];

/// What the user chose in the search.
#[derive(Debug, PartialEq, Eq)]
pub enum Chosen {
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

/// A row that can be chosen: a thread, by what matched of it.
#[derive(Clone)]
enum Choice {
    /// A thread listed with nothing typed, or found by its title, or else by what `hint` says.
    Thread(ThreadId, Option<nullcode_protocol::Hint>),
    Message(FoundMessage),
}

impl Choice {
    fn thread(&self) -> ThreadId {
        match self {
            Self::Thread(thread, _) => *thread,
            Self::Message(found) => found.thread,
        }
    }

    /// What tells it from every other row while the rows change under it.
    fn key(&self) -> (ThreadId, Option<ItemId>) {
        match self {
            Self::Thread(thread, _) => (*thread, None),
            Self::Message(found) => (found.thread, Some(found.item)),
        }
    }
}

pub struct Search {
    pub view: View,
    title: Text,
    status: Text,
    input: Input,
    rows: View,
    notice: Text,
    keys: Text,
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
    /// The row chosen.
    chosen: Option<(ThreadId, Option<ItemId>)>,
    /// The first row of what fits.
    top: usize,
    theme: Theme,
}

impl Search {
    /// A search not shown, hidden.
    pub fn new(app: &App) -> Self {
        let theme = app.theme();
        let title = Text::new(app, "").fg(theme.highlight_fg).bold().wrap(WrapMode::None);
        let status = Text::new(app, "").fg(theme.highlight_fg).wrap(WrapMode::None);
        let bar = View::new(app)
            .row()
            .justify(Justify::SpaceBetween)
            .padding_x(1)
            .bg(theme.highlight_bg)
            .child(&title)
            .child(&status);
        let input = Input::new(app).placeholder("Search threads").grow(1.0);
        let typing = View::new(app).row().padding_x(1).child(&input);
        let rows = View::new(app).column().grow(1.0).overflow(Overflow::Hidden);
        let notice = Text::new(app, "").fg(theme.error).padding_x(1).wrap(WrapMode::None).visible(false);
        let keys = Text::new(app, "").fg(theme.muted).wrap(WrapMode::None);
        let view =
            View::new(app).column().grow(1.0).child(&bar).child(&typing).child(&rows).child(&notice).child(&keys);
        view.visible(false);
        Self {
            view,
            title,
            status,
            input,
            rows,
            notice,
            keys,
            asked: None,
            requests: 0,
            answer: None,
            typed: 0,
            said: None,
            shown: None,
            chosen: None,
            top: 0,
            theme,
        }
    }

    /// Shows the search with nothing typed, for a screen that shows the thread `shown`, if it shows one, and gives it
    /// the keyboard.
    pub fn show(&mut self, shown: Option<ThreadId>) {
        self.shown = shown;
        self.input.set_value("");
        self.asked = None;
        self.answer = None;
        self.said = None;
        self.chosen = None;
        self.top = 0;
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
    /// nothing typed nothing is asked, and the recent threads show.
    pub fn due(&mut self, typed: u64) -> Option<ClientMessage> {
        if typed != self.typed {
            return None;
        }
        let query = self.input.value();
        if query.trim().is_empty() {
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

    /// Acts on `key`, and says what the user chose by it, if anything: up and down move among the rows, enter opens
    /// the one chosen, and escape, or ctrl+k again, goes back. Every other key is what is typed.
    pub fn key(&mut self, key: &KeyEvent, list: &OnMachine) -> Option<Option<Chosen>> {
        let choices = self.choices(list);
        let at = self.at(&choices);
        let chosen = match () {
            () if key.matches("up") => {
                self.chosen = at.and_then(|at| choices.get(at.checked_sub(1)?)).or(choices.first()).map(Choice::key);
                None
            }
            () if key.matches("down") => {
                let next = at.map_or(0, |at| (at + 1).min(choices.len().saturating_sub(1)));
                self.chosen = choices.get(next).map(Choice::key);
                None
            }
            () if key.matches("escape") || key.matches("ctrl+k") => Some(Chosen::Back),
            () if key.matches("enter") => match at.and_then(|at| choices.get(at)) {
                Some(Choice::Thread(thread, _)) => Some(Chosen::Open(*thread)),
                Some(Choice::Message(found)) => {
                    let find = found.find.clone();
                    Some(Chosen::Find { thread: found.thread, item: found.item, find })
                }
                None => None,
            },
            () => return None,
        };
        Some(chosen)
    }

    /// The rows that can be chosen, as the last answer and the list have them, with their headings.
    fn sections(&self, list: &OnMachine) -> Vec<(&'static str, Vec<Choice>)> {
        let listed = |thread: ThreadId| list.summary(thread).is_some();
        let typed = !self.input.value().trim().is_empty();
        let Some(answer) = self.answer.as_ref().filter(|_| typed) else {
            if typed {
                return Vec::new();
            }
            let mut recent: Vec<ThreadId> =
                list.listed().map(|summary| summary.id).filter(|id| Some(*id) != self.shown).collect();
            recent.sort_unstable_by_key(|id| std::cmp::Reverse(id.0));
            recent.truncate(RECENT);
            let recent = recent.into_iter().map(|id| Choice::Thread(id, None)).collect();
            return vec![("Recent Threads", recent)];
        };
        let found = answer.threads.iter().filter(|found| listed(found.thread));
        let (shown, mut threads): (Vec<&FoundThread>, Vec<&FoundThread>) =
            found.partition(|found| Some(found.thread) == self.shown);
        threads.extend(shown);
        let threads = threads.into_iter().map(|found| Choice::Thread(found.thread, found.hint.clone())).collect();
        let messages = answer.messages.iter().filter(|found| listed(found.thread)).cloned().map(Choice::Message);
        vec![("Threads", threads), ("In messages", messages.collect())]
    }

    fn choices(&self, list: &OnMachine) -> Vec<Choice> {
        self.sections(list).into_iter().flat_map(|(_, choices)| choices).collect()
    }

    /// Where the row chosen is among `choices`, which is the first where none is chosen or the one chosen is gone.
    fn at(&self, choices: &[Choice]) -> Option<usize> {
        let chosen = self.chosen.and_then(|chosen| choices.iter().position(|choice| choice.key() == chosen));
        chosen.or((!choices.is_empty()).then_some(0))
    }

    /// Draws the search as it stands, with `list` for what each thread found is, saying the link is `down` while it
    /// is.
    pub fn draw(&mut self, app: &App, list: &OnMachine, down: Option<&str>) {
        let (width, height) = app.size();
        let inside = usize::from(width).saturating_sub(2);
        let theme = self.theme;
        self.title.set_text(cut_end(app, "Search", inside));
        let status = down.unwrap_or_default();
        let fits = columns(app, "Search") + 1 + columns(app, status) <= inside;
        self.status.set_text(if fits { status } else { "" });
        let said = self.said.clone().unwrap_or_default();
        self.notice.visible(!said.is_empty()).set_text(cut_end(app, &one_line(app, &said), inside));
        self.keys.set_text(fitted(app, KEYS, usize::from(width)));
        let sections = self.sections(list);
        let choices: Vec<Choice> = sections.iter().flat_map(|(_, choices)| choices.iter().cloned()).collect();
        let at = self.at(&choices);
        self.chosen = at.map(|at| choices[at].key());
        // The bar, the row typed in, the keys, and the notice while it shows.
        let room = usize::from(height).saturating_sub(3 + usize::from(!said.is_empty()));
        self.rows.clear();
        let mut lines: Vec<(View, bool)> = Vec::new();
        for (heading, choices) in sections.iter().filter(|(_, choices)| !choices.is_empty()) {
            let heading = Text::new(app, cut_end(app, heading, inside)).fg(theme.muted).padding_x(1);
            lines.push((View::new(app).row().child(&heading.wrap(WrapMode::None)), false));
            for choice in choices {
                let chosen = Some(choice.key()) == self.chosen;
                for (line, first) in self.choice_lines(app, list, choice, chosen).into_iter().zip([true, false]) {
                    lines.push((line, chosen && !first));
                }
            }
        }
        if lines.is_empty() && self.answer.is_some() {
            let none = Text::new(app, cut_end(app, "No matching threads.", inside)).fg(theme.muted).padding_x(1);
            self.rows.add(&none.wrap(WrapMode::None));
            return;
        }
        // The second line of the row chosen is the last that must show.
        if let Some(last) = lines.iter().position(|(_, last)| *last) {
            self.top = self.top.min(last.saturating_sub(1)).max((last + 1).saturating_sub(room));
        }
        self.top = self.top.min(lines.len().saturating_sub(room));
        for (line, _) in lines.iter().skip(self.top).take(room) {
            self.rows.add(line);
        }
    }

    /// The two lines of the row of `choice`: where its thread stands and its title, and under them the message that
    /// matched, or why it matched, or else its project and its branch.
    fn choice_lines(&self, app: &App, list: &OnMachine, choice: &Choice, chosen: bool) -> Vec<View> {
        let theme = &self.theme;
        let inside = usize::from(app.size().0).saturating_sub(2);
        let Some(summary) = list.summary(choice.thread()) else { return Vec::new() };
        let project = list.project(summary.project).map(|project| one_line(app, &project.title)).unwrap_or_default();
        let branch = branch_shown(app, summary.head.as_ref(), summary.worktree);
        let line = || {
            let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            if chosen {
                view.bg(theme.surface);
            }
            view
        };
        let (first, second) = (line(), line());
        first.add(&Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None));
        let (word, color) = state_word(summary.state, theme);
        first.add(&Text::new(app, word).fg(color).width(STATE_COLUMNS as u16).wrap(WrapMode::None));
        // As T3 Code names beside the title the project of a row whose second line says what matched, but where that
        // is the project.
        let context = match choice {
            Choice::Thread(_, None) => String::new(),
            Choice::Thread(_, Some(hint)) if hint.field == HintField::Project => String::new(),
            _ => project.clone(),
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
                let marked = self.marked(&found.snippet, &found.marks);
                [Span::raw(indent), Span::raw(who).fg(color)].into_iter().chain(marked).collect()
            }
            Choice::Thread(_, Some(hint)) => {
                let field = match hint.field {
                    HintField::Branch => "Branch: ",
                    HintField::Project => "Project: ",
                };
                let marked = self.marked(&hint.text, &hint.marks);
                [Span::raw(indent), Span::raw(field).fg(theme.muted)].into_iter().chain(marked).collect()
            }
            Choice::Thread(_, None) => {
                let parts = [project.as_str(), branch.as_str(), &one_line(app, &summary.agent)].map(str::to_owned);
                let description = parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ");
                vec![Span::raw(indent), Span::raw(description).fg(theme.muted)]
            }
        };
        second.add(&Text::new(app, said).grow(1.0).wrap(WrapMode::None).truncate(true));
        vec![first, second]
    }

    /// `text`, from outside and on one line, muted, with what `marks` mark in it as T3 Code marks a match: in the
    /// text's own color, bold. Its control characters show nothing, as a terminal leaves them, which keeps the marks
    /// where they were made.
    fn marked(&self, text: &str, marks: &[Marked]) -> Vec<Span<'static>> {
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
            spans.push(Span::raw(piece(from, start)).fg(self.theme.muted));
            spans.push(Span::raw(piece(start, end)).fg(self.theme.foreground).bold());
            from = end;
        }
        spans.push(Span::raw(piece(from, characters.len())).fg(self.theme.muted));
        spans
    }
}
