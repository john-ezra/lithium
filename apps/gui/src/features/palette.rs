//! Search and the keys view, one dialog of two kinds, as the terminal interface's palette is. What it lists, in what
//! order, and what choosing a row does are the client library's, in [`lithium_client::search`]: this draws what that
//! lists, moves the choice by the arrow keys or the pointer, asks this machine's daemon for the threads and messages
//! that match once typing pauses, and carries out what is chosen.

use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, Heard, KeyState, Opening, Place, View};
use crate::keys::{self, Command, DialogKind, Hint, Owner};
use crate::listing::Listed;
use crate::look::{CHOICE, Look, SMALL_CODE, STRONG, UNIT};
use crate::parts::{self, Icon, Lit};
use crate::shown::Showing;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, HighlightStyle,
    IntoElement, Keystroke, ListAlignment, ListSizingBehavior, ListState, ParentElement, Render, SharedString,
    Stateful, StatefulInteractiveElement, Styled, StyledText, Subscription, Window, div,
};
use gpui_component::input::{InputEvent, InputState};
use lithium_client::client::{Notice, Outcome, Part, Ticket};
use lithium_client::daemons::Page;
use lithium_client::data::MarkedSpan;
use lithium_client::local::{folder_as_shown, home};
use lithium_client::machine::{ProjectAt, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::search::SearchResponse;
use lithium_client::search::{self, Choice, ChoiceKey, Chosen, KeyEntry, Listing, UNASSIGNED};
use lithium_client::settings::Section;
use std::rc::Rc;

enum PaletteRow {
    Heading(&'static str),
    Item { choice: Choice, key: ChoiceKey, chosen: bool },
}

pub struct Palette {
    palette: search::Palette,
    /// The command that showed it, which puts it away run again.
    by: Command,
    input: Entity<InputState>,
    /// The search asked of the daemon and not yet answered.
    asked: Option<Ticket>,
    /// Counts each change of what is typed, so that only the last one asks once typing pauses.
    typed: u64,
    list: ListState,
    /// Row height discriminants last synced into `list`, preserving scroll across arrow-key moves.
    list_shape: Vec<u8>,
    follow: bool,
    reset_scroll: bool,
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
        self.reset_scroll = true;
        self.follow = false;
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

    fn row(
        &self,
        choice: &Choice,
        key: ChoiceKey,
        chosen: bool,
        listed: &Listed,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("{key:?}"));
        let on = dialog::lit(chosen);
        let row = match choice {
            Choice::Command(at) => {
                let offered = &self.palette.offered()[*at];
                let slash = offered.slash.map(|name| {
                    let face = Look::global(cx).mono.clone();
                    div().font_family(face).text_size(SMALL_CODE).text_color(on.note(cx)).child(format!("/{name}"))
                });
                let keys = offered.key.as_deref().map(|keys| parts::keys_on(keys, on, cx));
                let runs = div().flex_none().flex().items_center().gap(UNIT * 1.5).children(slash).children(keys);
                let row = dialog::row(id, chosen, line(None, offered.title, None, Some(runs), on, cx), None, cx);
                row.children(offered.unavailable.clone().map(|why| dialog::under(why, on, cx)))
            }
            Choice::Settings(at) => {
                let name = Section::searched_at(*at).map_or("", Section::name);
                let name = format!("Settings · {name}");
                dialog::row(id, chosen, line(Some(Icon::Settings), name, None, None, on, cx), None, cx)
            }
            Choice::Project(project) => {
                let folder = folder_as_shown(&project.folder, self.home.as_deref());
                let said = [folder.as_str(), &project.on].into_iter().filter(|part| !part.is_empty());
                let said = said.collect::<Vec<_>>().join(" · ");
                let said = dialog::giving_way(dialog::beside(said, on, cx));
                let named = line(Some(Icon::Folder), project.title.clone(), Some(said), None, on, cx);
                dialog::row(id, chosen, named, None, cx)
            }
            Choice::Key(section, at) => {
                let Some(entry) = self.palette.key_entry(*section, *at) else { return div().into_any_element() };
                return key_row(id, entry, chosen, cx);
            }
            Choice::Thread(at, _) => thread_row(id, choice, *at, chosen, listed, cx),
            Choice::Message(found) => {
                thread_row(id, choice, ThreadAt::new(listed.machine(), found.thread), chosen, listed, cx)
            }
        };
        row.on_click(cx.listener(move |palette, _, _, cx| {
            palette.palette.choose(key);
            palette.choose(cx);
        }))
        .into_any_element()
    }
}

/// A row's first line: an icon where its kind has one, its name, beside it what is said of it, which the caller makes
/// give way to the name ([`dialog::giving_way`]) or be given way to ([`dialog::kept`]), and at the row's right the keys
/// that run it.
fn line(icon: Option<Icon>, name: impl IntoElement, said: Option<Div>, runs: Option<Div>, on: Lit, cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .gap(UNIT * 2.5)
        .children(icon.map(|icon| parts::icon(icon, on.note(cx))))
        .child(div().min_w_0().truncate().child(name))
        .children(said)
        .child(div().flex_1())
        .children(runs)
}

/// The thread's title and beside it where it is and what runs it; where something found in it says more, its project
/// beside its title where what matched is not the project, and what matched under that. A long title gives way to
/// what stands beside it, which is what tells two threads of one title apart.
fn thread_row(
    id: SharedString,
    choice: &Choice,
    at: ThreadAt,
    chosen: bool,
    listed: &Listed,
    cx: &App,
) -> Stateful<Div> {
    let colors = Look::global(cx).colors;
    let on = dialog::lit(chosen);
    let summary = listed.summary(at);
    let title: AnyElement = match summary.map_or("", |summary| summary.title.trim()) {
        "" => div().text_color(colors.muted).child("new thread").into_any_element(),
        title => SharedString::from(title.to_owned()).into_any_element(),
    };
    // What was found gives way where the row has no room for all of it.
    let words = |text: &str, marks: &[MarkedSpan]| div().min_w_0().truncate().child(marked(text, marks, on, cx));
    let found: Div = match choice {
        Choice::Message(found) => {
            let who = div().flex_none().text_color(if found.user { colors.accent } else { colors.success });
            div().flex().child(who.child(search::whose(found))).child(words(&found.snippet, &found.marks))
        }
        Choice::Thread(_, Some(found)) => {
            div().flex().child(search::field(found)).child(words(&found.text, &found.marks))
        }
        _ => {
            let said = dialog::kept(dialog::beside(search::described(listed, at).join(" · "), on, cx));
            return dialog::row(id, chosen, line(None, title, Some(said), None, on, cx), None, cx);
        }
    };
    let project = summary.and_then(|summary| listed.project_title(ProjectAt::new(at.machine, summary.project)));
    let project = project.filter(|_| search::beside(choice));
    let project = project.map(|project| dialog::kept(dialog::beside(project, on, cx)));
    dialog::row(id, chosen, line(None, title, project, None, on, cx), None, cx).child(dialog::under(found, on, cx))
}

/// What the key does and beside it where it works, and at the row's right the key.
fn key_row(id: SharedString, entry: &KeyEntry, chosen: bool, cx: &App) -> AnyElement {
    let on = dialog::lit(chosen);
    let key = match &entry.key {
        Some(key) => parts::keys_on(key, on, cx),
        None => dialog::beside(UNASSIGNED, on, cx).flex_none(),
    };
    let place = (!entry.place.is_empty()).then(|| dialog::giving_way(dialog::beside(entry.place.clone(), on, cx)));
    let named = line(None, SharedString::from(entry.does.clone()), place, Some(key), on, cx);
    dialog::row(id, chosen, named, None, cx).cursor_default().into_any_element()
}

/// The words found on a row lit so, what matched in the foreground and weighted, the rest quiet.
fn marked(text: &str, marks: &[MarkedSpan], on: Lit, cx: &App) -> StyledText {
    let (found, rest) = (Look::global(cx).colors.foreground, on.note(cx));
    let (mut whole, mut highlights) = (String::new(), Vec::new());
    for (piece, marked) in search::marked(text, marks) {
        let range = whole.len()..whole.len() + piece.len();
        whole.push_str(&piece);
        let color = if marked { found } else { rest };
        let weight = marked.then_some(STRONG);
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
            "up" => {
                self.palette.up(&Listed::of(cx));
                self.follow = true;
            }
            "down" => {
                self.palette.down(&Listed::of(cx));
                self.follow = true;
            }
            _ => return false,
        }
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
        self.reset_scroll = true;
        self.follow = false;
        self.list_shape.clear();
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
            list: ListState::new(0, ListAlignment::Top, dialog::TALL),
            list_shape: Vec::new(),
            follow: false,
            reset_scroll: false,
            home: home().map(|home| home.to_string_lossy().into_owned()),
            _typing: typing,
        }
    }
}

impl Render for Palette {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The keys view lists anew, so that a key the keybindings file has just rebound is named as it is bound now.
        self.palette.relist(&keys::bindings(cx));
        let colors = Look::global(cx).colors;
        let listed = Rc::new(Listed::of(cx));
        let listed_ref = listed.as_ref();
        let sections = self.palette.sections(listed_ref);
        let choices: Vec<Choice> = sections.iter().flat_map(|(_, rows)| rows.iter().cloned()).collect();
        let chosen_key =
            self.palette.at(&choices, listed_ref).map(|at| self.palette.choice_key(&choices[at], listed_ref));
        let mut entries: Vec<PaletteRow> = Vec::with_capacity(choices.len() + sections.len());
        let mut shape: Vec<u8> = Vec::with_capacity(choices.len() + sections.len());
        let mut chosen_row = None;
        for (heading, section_choices) in sections.into_iter().filter(|(_, rows)| !rows.is_empty()) {
            entries.push(PaletteRow::Heading(heading));
            shape.push(0);
            for choice in section_choices {
                let key = self.palette.choice_key(&choice, listed_ref);
                let is_chosen = Some(key) == chosen_key;
                if is_chosen {
                    chosen_row = Some(entries.len());
                }
                let two_lines = match &choice {
                    Choice::Command(at) => self.palette.offered()[*at].unavailable.is_some(),
                    Choice::Message(_) | Choice::Thread(_, Some(_)) => true,
                    _ => false,
                };
                shape.push(if two_lines { 2 } else { 1 });
                entries.push(PaletteRow::Item { choice, key, chosen: is_chosen });
            }
        }
        let is_keys = self.palette.is_keys();
        if self.reset_scroll || shape != self.list_shape {
            self.list.reset_with_uniform_height(entries.len(), CHOICE);
            self.list_shape = shape;
            self.reset_scroll = false;
        }
        if std::mem::take(&mut self.follow)
            && let Some(at) = chosen_row
        {
            self.list.scroll_to_reveal_item(at);
        }
        let nothing = entries.is_empty().then(|| self.palette.nothing()).flatten().map(|said| dialog::said(said, cx));
        let said = self.palette.said().map(|said| dialog::said(said.to_owned(), cx).text_color(colors.error));
        let field = dialog::field(Icon::Search, &self.input, cx);
        // What the chosen command acts on, in a pill that gives way where the bar has no room for all of it.
        let target = self.palette.target(listed_ref).map(|target| {
            parts::pill(cx).min_w_0().child(div().min_w_0().truncate().child(SharedString::from(target)))
        });
        let title = if self.by == Command::Commands { "Commands" } else { self.palette.title() };
        // The keys view is as tall with few keys found as with many, so that it stays where it is as it is typed in.
        let body: AnyElement = if entries.is_empty() {
            div()
                .min_h_0()
                .max_h(dialog::TALL)
                .pt(UNIT)
                .pb(UNIT * 1.5)
                .when(is_keys, |box_| box_.h(dialog::TALL))
                .children(nothing)
                .into_any_element()
        } else {
            let entries = Rc::new(entries);
            let render_row = cx.processor(move |palette: &mut Self, at: usize, _window, cx| match entries.get(at) {
                Some(PaletteRow::Heading(heading)) => dialog::heading(*heading, cx).into_any_element(),
                Some(PaletteRow::Item { choice, key, chosen }) => palette.row(choice, *key, *chosen, &listed, cx),
                None => div().into_any_element(),
            });
            let list = dialog::virtual_list(self.list.clone(), move |at, window, cx| render_row(at, window, cx));
            let list = if is_keys { list.with_sizing_behavior(ListSizingBehavior::Auto).h(dialog::TALL) } else { list };
            list.into_any_element()
        };
        dialog::frame(title, target, cx).child(field).child(body).children(said)
    }
}
