use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOpen, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Ask, Context, Feature};
use crate::fit::{columns, cut_end, folder_as_shown, one_line};
use crate::frame::Room;
use crate::keys_line::KeysLine;
use crate::list::OnMachine;
use crate::settings;
use crate::theme::Themed;
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::data::MarkedSpan;
use lithium_client::keys::{Command, Hint};
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::response::search::SearchResponse;
use lithium_client::search::{
    self as searching, Choice, ChoiceKey, Chosen, KeyEntry, Listing, Palette, UNASSIGNED, beside, described, field,
    whose,
};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;

pub use lithium_client::search::PAUSE;

/// Matches `STATE_COLUMNS` in the thread list.
const STATE_COLUMNS: usize = 9;

const TITLE_LEAST: usize = 12;

const KEY_MOST: usize = 20;

enum SearchChoice {
    Chosen(Chosen),
    Back,
}

enum SearchRow<'a> {
    Spacer,
    Heading(&'static str),
    Choice { choice: &'a Choice, key: ChoiceKey, chosen: bool, line: u8 },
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
    palette: Palette,
    asked: Option<Ticket>,
    /// Counts each change of what is typed, so that only the last one sends once typing pauses.
    typed: u64,
    window: Window<ChoiceKey>,
    home: Option<String>,
    room: Room,
}

impl Search {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks, home: Option<String>) -> Self {
        let palette = Palette::search(Vec::new(), Vec::new(), None);
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let input = Input::new(app).placeholder(palette.asks()).grow(1.0);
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
            palette,
            asked: None,
            typed: 0,
            window,
            home,
            room: room.clone(),
        }
    }

    pub fn compact_availability(&mut self, unavailable: Option<String>) -> bool {
        let offered = self.palette.offered_mut();
        let Some(compact) = offered.iter_mut().find(|row| row.command == Command::Compact) else { return false };
        let moved =
            compact.unavailable.as_deref() == Some(crate::slash::CHECKING) && compact.unavailable != unavailable;
        if moved {
            compact.unavailable = unavailable;
        }
        moved
    }

    pub fn show(&mut self, palette: Palette) {
        self.palette = palette;
        self.input.placeholder(self.palette.asks());
        self.input.set_value(self.palette.typed_text());
        self.typed += 1;
        self.asked = None;
        self.window.to_first();
        self.view.visible(true);
        self.input.focus();
    }

    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.input.on_change(move |cx, _| typed(cx));
    }

    pub fn typed(&mut self, cx: &mut dyn Context) -> u64 {
        self.palette.typed(&self.input.value());
        self.window.to_first();
        self.typed += 1;
        if let Some(asked) = self.asked.take() {
            cx.stop_hearing(asked);
        }
        self.typed
    }

    /// Asks the page's daemon what matches, once the typing has paused.
    pub fn due(&mut self, typed: u64, cx: &mut dyn DialogSurroundings) {
        if typed != self.typed {
            return;
        }
        if let Some(replaced) = self.asked.take() {
            cx.stop_hearing(replaced);
        }
        // Looking up provider commands can launch the adapter. Only do it for a matching search.
        if !self.palette.is_keys()
            && !self.palette.typed_text().trim_start_matches(searching::ACTIONS_ONLY).trim().is_empty()
            && let Some(at) = self.palette.offered().iter().position(|row| {
                row.command == Command::Compact && row.unavailable.as_deref() == Some(crate::slash::CHECKING)
            })
            && self.palette.choices(&cx.list().on(cx.on())).contains(&Choice::Command(at))
            && let Some(thread) = cx.model().thread_shown()
            && let Some(agent) = cx.model().agent()
        {
            let at = lithium_client::machine::FolderAt { machine: cx.on(), folder: thread.folder.clone() };
            cx.daemons().ask_commands(at, agent);
        }
        let Some(query) = self.palette.to_ask() else { return };
        let on = cx.model().on();
        let ticket = cx.model().up(on).then(|| cx.daemons().search(on, query).ok()).flatten();
        match ticket {
            Some(ticket) => {
                self.asked = Some(ticket);
                cx.hear(ticket);
            }
            None => self.palette.not_searched(false),
        }
    }

    pub fn tell(&mut self, said: String) {
        self.palette.tell(said);
    }

    /// `None` for a key it does not use; `Some(None)` for one it used to move, or to choose what does nothing.
    fn key(&mut self, key: &KeyEvent, list: &OnMachine, back: bool) -> Option<Option<SearchChoice>> {
        let chosen = match () {
            () if key.matches("up") => {
                self.palette.up(list);
                None
            }
            () if key.matches("down") => {
                self.palette.down(list);
                None
            }
            () if key.matches("escape") || back => Some(SearchChoice::Back),
            () if key.matches("enter") => self.palette.chosen(list).map(SearchChoice::Chosen),
            () => return None,
        };
        Some(chosen)
    }

    pub fn draw(&mut self, app: &App, list: &OnMachine, down: Option<&str>) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, Some(&self.status), &self.keys);
        self.notice.fg(theme.error);
        self.input.in_theme(&theme);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let title = if self.opened_by() == Some(Command::Commands) { "Commands" } else { self.palette.title() };
        self.title.set_text(cut_end(app, title, inside));
        let sections = self.palette.sections(list);
        let choices: Vec<Choice> = sections.iter().flat_map(|(_, choices)| choices.iter().cloned()).collect();
        let selected = self.palette.at(&choices, list).map(|at| &choices[at]);
        let chosen = selected.map(|choice| self.palette.choice_key(choice, list));
        let target = match selected {
            Some(Choice::Command(at)) => self.palette.offered()[*at].target.as_deref(),
            _ => None,
        };
        let status = one_line(app, down.or(target).unwrap_or_default());
        self.status.set_text(cut_end(app, &status, inside.saturating_sub(columns(app, title) + 1)));
        let said = self.palette.said().unwrap_or_default().to_owned();
        self.notice.visible(!said.is_empty()).set_text(cut_end(app, &one_line(app, &said), inside));
        let hints = if self.palette.is_keys() {
            self.palette.hints(list).to_vec()
        } else {
            let blocked =
                matches!(selected, Some(Choice::Command(at)) if self.palette.offered()[*at].unavailable.is_some());
            if blocked {
                vec![Hint::own("esc", "back"), Hint::own("↑↓", "choose")]
            } else {
                vec![Hint::own("enter", "open"), Hint::own("esc", "back"), Hint::own("↑↓", "choose")]
            }
        };
        let keys = match self.palette.is_keys() {
            true => self.named.beside(app, &hints, usize::from(width)),
            false => self.named.row(app, hints, usize::from(width)),
        };
        self.keys.set_text(keys);
        // The bar, the row typed in, the keys, and the notice while it shows.
        let room = usize::from(height).saturating_sub(2 + self.named.rows() + usize::from(!said.is_empty()));
        // The panel is centered, so a fixed height keeps its input in place as the results narrow.
        self.rows.height(room);
        self.rows.clear();
        let mut rows: Vec<SearchRow<'_>> = Vec::new();
        let mut chosen_last: Option<usize> = None;
        for (heading, section_choices) in sections.iter().filter(|(_, choices)| !choices.is_empty()) {
            rows.push(SearchRow::Spacer);
            rows.push(SearchRow::Heading(heading));
            for choice in section_choices {
                let count = self.choice_line_count(app, list, choice, inside);
                if count == 0 {
                    continue;
                }
                let key = self.palette.choice_key(choice, list);
                let is_chosen = Some(key) == chosen;
                for line in 0..count {
                    if is_chosen && line + 1 == count && chosen_last.is_none() {
                        chosen_last = Some(rows.len());
                    }
                    rows.push(SearchRow::Choice { choice, key, chosen: is_chosen, line });
                }
            }
        }
        if rows.is_empty()
            && let Some(said) = self.palette.nothing()
        {
            let none = Text::new(app, cut_end(app, said, inside)).fg(theme.muted).padding_x(1);
            self.rows.add(&none.wrap(WrapMode::None));
            return;
        }
        let mark = chosen.zip(chosen_last).map(|(chosen, last)| (chosen, last.saturating_sub(1)..last + 1));
        let shown = self.window.show(rows.len(), room, mark);
        let key_column = if self.palette.is_keys() { self.key_column_width(app, usize::from(width)) } else { 0 };
        let visible = &rows[shown];
        let mut at = 0;
        while at < visible.len() {
            match &visible[at] {
                SearchRow::Spacer => {
                    self.rows.add(&View::new(app).height(1));
                    at += 1;
                }
                SearchRow::Heading(heading) => {
                    let heading = Text::new(app, cut_end(app, heading, inside)).bold().padding_x(1);
                    self.rows.add(&View::new(app).row().child(&heading.wrap(WrapMode::None)));
                    at += 1;
                }
                SearchRow::Choice { choice, key, chosen, line } => {
                    let start = usize::from(*line);
                    let mut count = 1;
                    while at + count < visible.len()
                        && matches!(
                            visible[at + count],
                            SearchRow::Choice { line: next, .. } if usize::from(next) == start + count
                        )
                    {
                        count += 1;
                    }
                    for view in
                        self.choice_lines(app, list, choice, *chosen, key_column).into_iter().skip(start).take(count)
                    {
                        self.window.row(&view, *key);
                        self.rows.add(&view);
                    }
                    at += count;
                }
            }
        }
    }

    fn key_column_width(&self, app: &App, width: usize) -> usize {
        let room = width.saturating_sub(4);
        let keys = self.palette.listed_keys().iter().flat_map(|(_, keys)| keys);
        let widest = keys.map(|listed| columns(app, listed.key.as_deref().unwrap_or(UNASSIGNED))).max();
        widest.unwrap_or(0).min(KEY_MOST).min(room / 2)
    }

    fn choice_line_count(&self, app: &App, list: &OnMachine, choice: &Choice, inside: usize) -> u8 {
        match choice {
            Choice::Command(at) => {
                let offered = &self.palette.offered()[*at];
                if offered.unavailable.is_some() {
                    return 2;
                }
                let has_routes = offered.slash.is_some() || offered.key.as_deref().is_some_and(|key| !key.is_empty());
                if !has_routes {
                    return 1;
                }
                let routes_columns = match (offered.slash, offered.key.as_deref()) {
                    (Some(slash), Some(key)) => 1 + columns(app, slash) + columns(app, " · ") + columns(app, key),
                    (Some(slash), None) => 1 + columns(app, slash),
                    (None, Some(key)) => columns(app, key),
                    (None, None) => 0,
                };
                if routes_columns + TITLE_LEAST + 4 > inside { 2 } else { 1 }
            }
            Choice::Settings(_) | Choice::Project(_) => 1,
            Choice::Key(section, at) => u8::from(self.palette.key_entry(*section, *at).is_some()),
            Choice::Thread(thread, _) => {
                if Listing::summary(list, *thread).is_some() {
                    2
                } else {
                    0
                }
            }
            Choice::Message(found) => {
                if Listing::summary(list, list.at(found.thread)).is_some() {
                    2
                } else {
                    0
                }
            }
        }
    }

    fn choice_lines(&self, app: &App, list: &OnMachine, choice: &Choice, chosen: bool, key_column: usize) -> Vec<View> {
        let theme = app.theme();
        let inside = usize::from(self.room.width()).saturating_sub(2);
        let thread = match choice {
            Choice::Command(at) => {
                let offered = &self.palette.offered()[*at];
                let slash = offered.slash.map(|name| format!("/{name}"));
                let routes =
                    [slash.as_deref(), offered.key.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
                let crowded = columns(app, &routes) + TITLE_LEAST + 4 > inside;
                let beside = if crowded { "" } else { &routes };
                let mut lines = vec![self.named_line(app, offered.title, beside, chosen)];
                let detail = offered
                    .unavailable
                    .as_deref()
                    .or_else(|| (crowded && !routes.is_empty()).then_some(routes.as_str()));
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
            Choice::Settings(at) => {
                let name = settings::Section::searched_at(*at).map_or("", settings::Section::name);
                return vec![self.named_line(app, &format!("Settings · {name}"), "", chosen)];
            }
            Choice::Project(project) => {
                let folder = folder_as_shown(&project.folder, self.home.as_deref());
                let beside = [folder.as_str(), &project.on].into_iter().filter(|part| !part.is_empty());
                let beside = beside.collect::<Vec<_>>().join(" · ");
                return vec![self.named_line(app, &project.title, &beside, chosen)];
            }
            Choice::Key(section, at) => {
                let listed = self.palette.key_entry(*section, *at);
                return listed.map(|listed| self.key_line(app, listed, chosen, key_column)).into_iter().collect();
            }
            Choice::Thread(thread, _) => *thread,
            Choice::Message(found) => list.at(found.thread),
        };
        let described = described(list, thread);
        let list = list.on(thread.machine);
        let Some(summary) = list.summary(thread.id) else { return Vec::new() };
        let project = list.project_title(summary.project).map(|title| one_line(app, &title)).unwrap_or_default();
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
        let context = if beside(choice) { project } else { String::new() };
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
                let color = if found.user { theme.accent } else { theme.success };
                let marked = marked(&found.snippet, &found.marks, &theme);
                [Span::raw(indent), Span::raw(whose(found)).fg(color)].into_iter().chain(marked).collect()
            }
            Choice::Thread(_, Some(hint)) => {
                let marked = marked(&hint.text, &hint.marks, &theme);
                [Span::raw(indent), Span::raw(field(hint)).fg(theme.muted)].into_iter().chain(marked).collect()
            }
            _ => {
                let parts = described.iter().map(|part| one_line(app, part)).filter(|part| !part.is_empty());
                let description = parts.collect::<Vec<_>>().join(" · ");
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

    fn key_line(&self, app: &App, listed: &KeyEntry, chosen: bool, column: usize) -> View {
        let theme = app.theme();
        let room = usize::from(self.room.width()).saturating_sub(4);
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

fn marked(text: &str, marks: &[MarkedSpan], theme: &Theme) -> Vec<Span<'static>> {
    let pieces = searching::marked(text, marks).into_iter();
    let span = |(piece, marked): (String, bool)| match marked {
        true => Span::raw(piece).fg(theme.foreground).bold(),
        false => Span::raw(piece).fg(theme.muted),
    };
    pieces.map(span).collect()
}

fn close(cx: &mut dyn DialogSurroundings) -> DialogOutcome {
    cx.close();
    DialogOutcome::Took
}

/// It owns no command, and hears what it searched for.
impl Feature for Search {
    fn heard(&mut self, _: &App, ticket: Ticket, _: Machine, answer: Answer, _: &mut dyn Context) {
        if self.asked != Some(ticket) {
            return;
        }
        match answer {
            Answer::Response(Response::Search(SearchResponse::Found { threads, messages })) => {
                self.asked = None;
                self.palette.found(threads, messages);
            }
            Answer::Dropped => {
                self.asked = None;
                self.palette.not_searched(true);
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
        Some(if self.palette.is_keys() {
            Command::Keys
        } else if self.palette.typed_text().starts_with(searching::ACTIONS_ONLY) {
            Command::Commands
        } else {
            Command::Palette
        })
    }

    fn hide(&mut self) {
        self.view.visible(false);
    }

    fn hidden(&mut self, _: &App, around: &mut dyn DialogSurroundings) {
        if let Some(asked) = self.asked.take() {
            around.stop_hearing(asked);
        }
    }

    fn key(&mut self, _: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let on = around.on();
        let Some(chosen) = Search::key(self, key, &around.list().on(on), back) else { return DialogOutcome::Passed };
        let chosen = match chosen {
            Some(SearchChoice::Back) => return close(around),
            Some(SearchChoice::Chosen(chosen)) => chosen,
            None => return DialogOutcome::Took,
        };
        let ask = match chosen {
            Chosen::Run(command) => {
                around.close();
                Ask::Run(command)
            }
            Chosen::Settings(at) => {
                let Some(section) = settings::Section::searched_at(at) else { return DialogOutcome::Took };
                around.close();
                around.queue(Ask::Run(Command::Settings));
                Ask::OpenDialog(DialogOpen::Settings(section))
            }
            // The new thread being started holds its first message, so it keeps the page, as when the projects list is asked for.
            Chosen::Open(_) | Chosen::Find { .. } | Chosen::Project { .. } if around.starting() => {
                return DialogOutcome::Took;
            }
            Chosen::Project { key, .. } => Ask::ResumeProject(key),
            Chosen::Open(thread) => Ask::Found { thread, find: None },
            Chosen::Find { thread, item, find } => Ask::Found { thread, find: Some((find, item)) },
        };
        around.queue(ask);
        DialogOutcome::Took
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        self.palette.choose(self.window.pointed(row)?);
        Some(PointerAction::enter())
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        // Listed anew, so that a key the keybindings file has just rebound is named as it is bound now.
        self.palette.relist(&around.bindings());
        Search::draw(self, app, &around.list().on(around.on()), around.down());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use lithium_protocol::{Found, FoundMessage, FoundThread, ItemId, MarkedSpan, ThreadId, ThreadState};

    #[test]
    fn virtualized_search_scrolls_and_opens_two_line_choices_at_viewport_edges() {
        let list_threads: Vec<_> = (1..=30u64)
            .map(|id| summary(id, "/home/someone/project", &format!("Thread item {id}"), ThreadState::Idle))
            .collect();
        let (app, sent) = listing(100, 18, list_threads);
        crate::testing::shortcut(&app, "f f");
        app.type_text("item");
        app.advance(PAUSE);
        settled(&app);
        let req = request_of(|m| matches!(m, lithium_protocol::ClientMessage::Search(_)));
        let found_threads: Vec<FoundThread> =
            (1..=15u64).map(|id| FoundThread { thread: ThreadId(id), hint: None }).collect();
        let found_messages: Vec<FoundMessage> = (16..=30u64)
            .map(|id| FoundMessage {
                thread: ThreadId(id),
                item: ItemId(1),
                user: false,
                snippet: format!("Matched item {id} snippet"),
                marks: vec![MarkedSpan { start: 8, end: 12 }],
                find: "item".to_owned(),
            })
            .collect();
        app.proxy()
            .send(lithium_testing::reply(req, Ok(Found { threads: found_threads, messages: found_messages })))
            .unwrap();
        let top_frame = settled(&app);
        // Thread 1 is the shown thread, which Palette ranks last among Threads; Thread 2 is first.
        assert!(top_frame.contains("Thread item 2"), "{top_frame}");

        // Scroll past the 15 Threads (2..=15, then 1) into "In messages" (16, 17).
        for _ in 0..16 {
            app.press("down");
        }
        let scrolled = settled(&app);
        assert!(scrolled.contains("Thread item 17"), "{scrolled}");
        assert!(scrolled.contains("Matched item 17 snippet"), "{scrolled}");

        // Click on the visible row for Thread item 16 to verify virtualized click targets match.
        let y = scrolled.lines().position(|line| line.contains("Thread item 16")).unwrap() as u16;
        let x = scrolled.lines().nth(usize::from(y)).unwrap().find("Thread item 16").unwrap() as u16;
        app.click(x, y);
        settled(&app);
        assert!(
            sent.borrow().iter().any(|m| matches!(
                m,
                lithium_protocol::ClientMessage::Open(lithium_protocol::request::Open { thread: ThreadId(16) })
            )),
            "clicking Thread 16 did not open it: {:?}",
            sent.borrow()
        );
    }
}
