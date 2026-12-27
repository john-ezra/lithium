//! Search and the keys view, one dialog of two kinds, as the terminal interface's palette is. What it lists, in what
//! order, and what choosing a row does are the client library's, in [`lithium_client::search`]: this draws what that
//! lists, moves the choice by the arrow keys or the pointer, asks this machine's daemon for the threads and messages
//! that match once typing pauses, and carries out what is chosen.

use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, Heard, KeyState, Opening, Place, View};
use crate::keys::{self, Command, DialogKind, Hint, Owner};
use crate::listing::Listed;
use crate::look::{Look, TEXT, UNIT};
use crate::shown::Showing;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    HighlightStyle, InteractiveElement, IntoElement, Keystroke, ParentElement, Render, ScrollHandle, SharedString,
    Stateful, StatefulInteractiveElement, Styled, StyledText, Subscription, Window, div,
};
use gpui_component::input::{Input, InputEvent, InputState};
use lithium_client::client::{Notice, Outcome, Part, Ticket};
use lithium_client::daemons::Page;
use lithium_client::data::MarkedSpan;
use lithium_client::local::{folder_as_shown, home};
use lithium_client::machine::{ProjectAt, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::search::SearchResponse;
use lithium_client::search::{self, Choice, ChoiceKey, Chosen, KeyEntry, Listing, UNASSIGNED};
use lithium_client::settings::Section;

pub struct Palette {
    palette: search::Palette,
    /// The command that showed it, which puts it away run again.
    by: Command,
    input: Entity<InputState>,
    /// The search asked of the daemon and not yet answered.
    asked: Option<Ticket>,
    /// Counts each change of what is typed, so that only the last one asks once typing pauses.
    typed: u64,
    scroll: ScrollHandle,
    /// The user's home, from which folders are named.
    home: Option<String>,
    _typing: Subscription,
}

impl EventEmitter<Ask> for Palette {}

impl Palette {
    /// What was typed changed: the palette lists anew at once, and asks the daemon once typing pauses.
    fn typed(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value();
        self.palette.typed(&text);
        self.asked = None;
        self.typed += 1;
        self.scroll.scroll_to_item(0);
        let typed = self.typed;
        cx.spawn(async move |palette, cx| {
            cx.background_executor().timer(search::PAUSE).await;
            _ = palette.update(cx, |palette, cx| palette.due(typed, cx));
        })
        .detach();
        cx.notify();
    }

    /// Asks the page's daemon what matches, where nothing was typed since.
    fn due(&mut self, typed: u64, cx: &mut Context<Self>) {
        if typed != self.typed {
            return;
        }
        let Some(query) = self.palette.to_ask() else { return cx.notify() };
        let machine = Showing::global(cx).machine();
        let daemons = Daemons::global(cx);
        let up = daemons.snapshot().machines().iter().any(|state| state.machine == machine && state.down.is_none());
        match daemons.client().filter(|_| up) {
            Some(client) => self.asked = Some(client.search(machine, query)),
            None => self.palette.not_searched(false),
        }
        cx.notify();
    }

    /// Carries out the chosen row, where it does anything.
    fn choose(&mut self, cx: &mut Context<Self>) {
        let listed = Listed::of(cx);
        let Some(chosen) = self.palette.chosen(&listed) else { return };
        // The new thread being started holds its first message, so it keeps the page, as when the projects list is
        // asked for.
        let starting =
            matches!(Showing::global(cx).page(), Page::New(_)) && Daemons::global(cx).snapshot().new_thread().starting;
        let ask = match chosen {
            Chosen::Run(command) => return cx.emit(Ask::Run(command)),
            Chosen::Open(_) | Chosen::Find { .. } | Chosen::Project { .. } if starting => return,
            Chosen::Open(thread) => Ask::Found { thread, find: None },
            Chosen::Find { thread, item, find } => Ask::Found { thread, find: Some((find, item)) },
            Chosen::Project { at, .. } => Ask::Enter(at),
            Chosen::Settings(at) => {
                let Some(section) = Section::searched_at(at) else { return };
                Ask::PutUp(Opening::Settings(section))
            }
        };
        cx.emit(Ask::Close);
        cx.emit(ask);
    }

    /// Keeps the chosen row in view.
    fn follow(&self, cx: &App) {
        let listed = Listed::of(cx);
        let sections = self.palette.sections(&listed);
        let choices: Vec<Choice> = sections.iter().flat_map(|(_, rows)| rows.iter().cloned()).collect();
        let Some(at) = self.palette.at(&choices, &listed) else { return };
        // Each section's heading is a child before its rows.
        let mut child = 0;
        let mut seen = 0;
        for (_, rows) in sections.iter().filter(|(_, rows)| !rows.is_empty()) {
            child += 1;
            if at < seen + rows.len() {
                return self.scroll.scroll_to_item(child + at - seen);
            }
            child += rows.len();
            seen += rows.len();
        }
    }

    fn row(
        &self,
        choice: &Choice,
        key: ChoiceKey,
        chosen: bool,
        listed: &Listed,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("{key:?}"));
        let row = match choice {
            Choice::Command(at) => {
                let offered = &self.palette.offered()[*at];
                let slash = offered.slash.map(|name| format!("/{name}"));
                let routes = [slash.as_deref(), offered.key.as_deref()].into_iter().flatten().collect::<Vec<_>>();
                let routes = (!routes.is_empty()).then(|| SharedString::from(routes.join(" · ")));
                let row = dialog::row(id, chosen, offered.title, routes, cx);
                row.children(offered.unavailable.clone().map(|why| dialog::under(why, cx)))
            }
            Choice::Settings(at) => {
                let name = Section::searched_at(*at).map_or("", Section::name);
                dialog::row(id, chosen, format!("Settings · {name}"), None, cx)
            }
            Choice::Project(project) => {
                let folder = folder_as_shown(&project.folder, self.home.as_deref());
                let beside = [folder.as_str(), &project.on].into_iter().filter(|part| !part.is_empty());
                let beside = beside.collect::<Vec<_>>().join(" · ");
                dialog::row(id, chosen, project.title.clone(), Some(beside.into()), cx)
            }
            Choice::Key(section, at) => {
                let Some(entry) = self.palette.key_entry(*section, *at) else { return div().into_any_element() };
                return self.key_row(id, entry, chosen, cx);
            }
            Choice::Thread(at, _) => self.thread_row(id, choice, *at, chosen, listed, cx),
            Choice::Message(found) => {
                self.thread_row(id, choice, ThreadAt::new(listed.machine(), found.thread), chosen, listed, cx)
            }
        };
        row.on_click(cx.listener(move |palette, _, _, cx| {
            palette.palette.choose(key);
            palette.choose(cx);
        }))
        .into_any_element()
    }

    /// The thread's title, with its project at the right where what matched is not the project, and under it what
    /// matched, or else where it is and what runs it.
    fn thread_row(
        &self,
        id: SharedString,
        choice: &Choice,
        at: ThreadAt,
        chosen: bool,
        listed: &Listed,
        cx: &App,
    ) -> Stateful<Div> {
        let colors = Look::global(cx).colors;
        let summary = listed.summary(at);
        let project = summary.and_then(|summary| listed.project_title(ProjectAt::new(at.machine, summary.project)));
        let beside = project.filter(|_| search::beside(choice)).map(SharedString::from);
        let title: AnyElement = match summary.map_or("", |summary| summary.title.trim()) {
            "" => div().text_color(colors.muted).child("new thread").into_any_element(),
            title => SharedString::from(title.to_owned()).into_any_element(),
        };
        let said: AnyElement = match choice {
            Choice::Message(found) => {
                let who = div().flex_none().text_color(if found.user { colors.accent } else { colors.success });
                let words = marked(&found.snippet, &found.marks, cx);
                div().flex().child(who.child(search::whose(found))).child(words).into_any_element()
            }
            Choice::Thread(_, Some(found)) => {
                let words = marked(&found.text, &found.marks, cx);
                div().flex().child(search::field(found)).child(words).into_any_element()
            }
            _ => SharedString::from(search::described(listed, at).join(" · ")).into_any_element(),
        };
        dialog::row(id, chosen, title, beside, cx).child(dialog::under(said, cx))
    }

    /// The key in the monospace face, then what it does, and muted at the right where it works.
    fn key_row(&self, id: SharedString, entry: &KeyEntry, chosen: bool, cx: &mut Context<Self>) -> AnyElement {
        let look = Look::global(cx);
        let (colors, mono) = (look.colors, look.mono.clone());
        let key = match &entry.key {
            Some(key) => div().text_color(colors.accent).child(key.clone()),
            None => div().text_color(colors.muted).child(UNASSIGNED),
        };
        let key = key.w(UNIT * 40.).flex_none().truncate().font_family(mono);
        let place = (!entry.place.is_empty()).then(|| SharedString::from(entry.place.clone()));
        let name = div().flex().child(key).child(div().min_w_0().truncate().child(entry.does.clone()));
        dialog::row(id, chosen, name, place, cx).cursor_default().into_any_element()
    }
}

/// The words found, what matched in the foreground and weighted, the rest muted.
fn marked(text: &str, marks: &[MarkedSpan], cx: &App) -> StyledText {
    let colors = Look::global(cx).colors;
    let (mut whole, mut highlights) = (String::new(), Vec::new());
    for (piece, marked) in search::marked(text, marks) {
        let range = whole.len()..whole.len() + piece.len();
        whole.push_str(&piece);
        let color = if marked { colors.foreground } else { colors.muted };
        let weight = marked.then_some(FontWeight::SEMIBOLD);
        highlights
            .push((range, HighlightStyle { color: Some(color), font_weight: weight, ..HighlightStyle::default() }));
    }
    StyledText::new(whole).with_highlights(highlights)
}

impl View for Palette {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Search), Owner::Dialog(DialogKind::Keys)];

    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if keystroke.modifiers.modified() {
            return false;
        }
        match keystroke.key.as_str() {
            "escape" => cx.emit(Ask::Close),
            "enter" => self.choose(cx),
            "up" => self.palette.up(&Listed::of(cx)),
            "down" => self.palette.down(&Listed::of(cx)),
            _ => return false,
        }
        self.follow(cx);
        cx.notify();
        true
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        self.palette.hints(&Listed::of(cx)).to_vec()
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState { opened_by: Some(self.by), ..KeyState::default() }
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        Some(self.input.read(cx).focus_handle(cx))
    }

    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Answered { ticket, outcome, last }) if Some(*ticket) == self.asked => {
                match outcome {
                    Outcome::Response(Response::Search(SearchResponse::Found { threads, messages })) => {
                        self.palette.found(threads.clone(), messages.clone());
                    }
                    Outcome::Dropped => self.palette.not_searched(true),
                    _ => {}
                }
                if *last {
                    self.asked = None;
                }
                cx.notify();
            }
            Heard::Notice(Notice::Changed(Part::List | Part::Machines)) | Heard::Link => cx.notify(),
            _ => {}
        }
    }

    fn opened(&mut self, opening: &Opening, window: &mut Window, cx: &mut Context<Self>) {
        let Opening::Palette(by, offered, here) = opening else { return };
        self.by = *by;
        self.palette = match by {
            Command::Keys => search::Palette::keys(here.clone(), &keys::bindings(cx)),
            _ => {
                // Settings' pages are listed where Settings can open, as the terminal lists them.
                let settings =
                    offered.iter().any(|offered| offered.command == Command::Settings && offered.unavailable.is_none());
                let pages = if settings { Section::searched() } else { Vec::new() };
                search::Palette::search(offered.clone(), pages, Showing::global(cx).page().thread())
            }
        };
        self.asked = None;
        let asks = self.palette.asks();
        // The list of commands is search with what lists the commands alone typed already.
        let typed = if *by == Command::Commands { search::ACTIONS_ONLY } else { "" };
        self.palette.typed(typed);
        self.input.update(cx, |input, cx| {
            input.set_value(typed, window, cx);
            input.set_placeholder(asks, window, cx);
        });
        self.scroll.scroll_to_item(0);
        cx.notify();
    }
}

impl Feature for Palette {
    const PLACE: Place = Place::Dialog;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let typing = cx.subscribe(&input, |palette: &mut Self, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                palette.typed(cx);
            }
        });
        Self {
            palette: search::Palette::search(Vec::new(), Vec::new(), None),
            by: Command::Palette,
            input,
            asked: None,
            typed: 0,
            scroll: ScrollHandle::new(),
            home: home().map(|home| home.to_string_lossy().into_owned()),
            _typing: typing,
        }
    }
}

impl Render for Palette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The keys view lists anew, so that a key the keybindings file has just rebound is named as it is bound now.
        self.palette.relist(&keys::bindings(cx));
        let colors = Look::global(cx).colors;
        let listed = Listed::of(cx);
        let sections = self.palette.sections(&listed);
        let choices: Vec<Choice> = sections.iter().flat_map(|(_, rows)| rows.iter().cloned()).collect();
        let chosen = self.palette.at(&choices, &listed).map(|at| self.palette.choice_key(&choices[at], &listed));
        let mut rows: Vec<AnyElement> = Vec::new();
        for (heading, choices) in sections.iter().filter(|(_, rows)| !rows.is_empty()) {
            rows.push(dialog::heading(*heading).into_any_element());
            for choice in choices {
                let key = self.palette.choice_key(choice, &listed);
                rows.push(self.row(choice, key, Some(key) == chosen, &listed, cx));
            }
        }
        let nothing = rows.is_empty().then(|| self.palette.nothing()).flatten().map(|said| dialog::said(said, cx));
        let said = self.palette.said().map(|said| dialog::said(said.to_owned(), cx).text_color(colors.error));
        let room = window.viewport_size().height * 0.6;
        let field = dialog::field(Input::new(&self.input).appearance(false), cx);
        let list = div()
            .id("palette-rows")
            .max_h(room)
            .when(self.palette.is_keys(), |list| list.h(room))
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .pb(UNIT * 2.)
            .children(rows)
            .children(nothing);
        let status = self.palette.target(&listed).map(SharedString::from);
        let title = if self.by == Command::Commands { "Commands" } else { self.palette.title() };
        dialog::frame(title, status, cx).text_size(TEXT).child(field).child(list).children(said)
    }
}
