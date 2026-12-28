//! Issues, Alt+I and `/issues`, as the terminal interface shows them: how the page's machine's connection to Linear
//! stands, the open issues of the teams each project is bound to, a team bound or let go for the page's project, and an
//! issue linked to the page's thread, which its details then list, or started in a new thread. Settings > Source
//! control & issues opens it at the personal API key that connects the group, typed into a field that draws only a dot
//! for each character, which no text field, and so no field's undo, selection or clipboard, ever sees, and which is
//! cleared as it is sent and as the dialog opens or goes. What it shows, what its keys do and every word said are the
//! client library's, in [`lithium_client::issues`]; this draws them.

use super::schedules::page_project;
use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, Heard, KeyState, Opening, Place, View};
use crate::keys::{self, Command, DialogKind, Hint, Owner};
use crate::look::{self, CHOICE, EMPHASIS, LINE, Look, MARGIN, SMALL, UNIT, tabular};
use crate::shown::Showing;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Context, FocusHandle, InteractiveElement, IntoElement, Keystroke, ListAlignment, ListState,
    ParentElement, Pixels, Render, StatefulInteractiveElement, Styled, Window, div, px,
};
use lithium_client::client::{Notice, Outcome, Ticket};
use lithium_client::data::{IssueLink, LinearAsk, ProjectId, ThreadId};
use lithium_client::issues::{self, Awaited, Here, LOADING, NO_ISSUES, PASTE_KEY, Request, Row, Stage};
use lithium_client::machine::{Machine, ProjectAt};
use lithium_client::response::Response;
use lithium_client::response::linear::LinearResponse;
use lithium_client::settings::Fit;
use std::rc::Rc;

/// An issue's key, in a column of its own, as "ENG-123".
const KEY: Pixels = px(88.);

pub struct Issues {
    focus: FocusHandle,
    list: ListState,
    list_shape: Vec<(u8, usize)>,
    follow: bool,
    reset_scroll: bool,
    state: issues::Issues<Ticket>,
}

/// The page's thread and the issues linked to it, and the page's project with its title, on the dialog's machine.
struct Around {
    thread: Option<ThreadId>,
    linked: Vec<IssueLink>,
    project: Option<(ProjectId, String)>,
    starts: bool,
}

impl Around {
    fn of(on: Machine, cx: &App) -> Self {
        let snapshot = Daemons::global(cx).snapshot();
        let thread = Showing::global(cx).page().thread().filter(|at| at.machine == on);
        let held = thread.and_then(|at| snapshot.thread(at)).map(|of| of.thread());
        let linked = held.map(|thread| thread.issues.clone()).unwrap_or_default();
        let project = page_project(cx).filter(|at| at.machine == on).and_then(|at| {
            let title = snapshot.list().projects.get(&at)?.title.clone();
            Some((at.id, title))
        });
        Self { thread: thread.map(|at| at.id), linked, project, starts: !snapshot.new_thread().starting }
    }

    fn here(&self) -> Here<'_> {
        let project = self.project.as_ref().map(|(id, title)| (*id, title.as_str()));
        Here { thread: self.thread, linked: &self.linked, project, starts: self.starts }
    }
}

/// How the app sets a name on one line, and a reason as it is, which the row wraps.
struct DesktopFit;

impl Fit for DesktopFit {
    fn one_line(&self, text: &str) -> String {
        look::one_line(text)
    }

    fn wrapped(&self, text: &str) -> Vec<String> {
        vec![look::one_line(text)]
    }
}

impl Issues {
    fn on(&self) -> Machine {
        self.state.on()
    }

    fn reachable(&self, cx: &App) -> bool {
        Daemons::global(cx).reaches(self.on())
    }

    /// The ask goes to the machine's daemon, the one it replaces let go.
    fn send(&mut self, awaited: Awaited, ask: LinearAsk, cx: &App) {
        let client = Daemons::global(cx).client();
        let ticket = client.map(|client| client.ask_linear(self.on(), ask));
        if let (Some(replaced), Some(client)) = (self.state.sending(awaited, ticket), client) {
            client.stop_hearing(replaced);
        }
    }

    fn asked(&mut self, request: Option<Request>, cx: &mut Context<Self>) {
        match request {
            Some(Request::Back) if self.state.shows_key() => {
                self.let_go(cx);
                cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Settings)));
            }
            Some(Request::Back) => {
                self.let_go(cx);
                cx.emit(Ask::Close);
            }
            Some(Request::Ask(awaited, ask)) => self.send(awaited, ask, cx),
            Some(Request::Start { project, text }) => {
                let at = ProjectAt::new(self.on(), project);
                let folder =
                    Daemons::global(cx).snapshot().list().projects.get(&at).map(|project| project.folder.clone());
                if let Some(folder) = folder {
                    self.let_go(cx);
                    cx.emit(Ask::Close);
                    cx.emit(Ask::New { machine: self.on(), folder, text: Some(text) });
                }
            }
            None => {}
        }
    }

    /// Nothing still asked is heard, and nothing typed of the key is kept, once it goes.
    fn let_go(&mut self, cx: &App) {
        self.state.hide();
        let client = Daemons::global(cx).client();
        for ticket in self.state.let_go() {
            if let Some(client) = client {
                client.stop_hearing(ticket);
            }
        }
    }

    fn row(&self, at: usize, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let look = Look::global(cx);
        let (colors, tones) = (look.colors, look.tones);
        let line = || div().flex_none().px(MARGIN).line_height(LINE);
        match row {
            Row::Loading => dialog::said(LOADING, cx).into_any_element(),
            Row::Team(name) => dialog::heading(name.clone(), cx).into_any_element(),
            Row::TeamRefused(reason) => line().text_color(colors.error).child(reason.clone()).into_any_element(),
            Row::NoIssues => line().text_color(colors.muted).child(NO_ISSUES).into_any_element(),
            Row::Issue { at: issue, key, title, end, closed, chosen } => {
                let issue = *issue;
                let on = dialog::lit(*chosen);
                // An issue that is closed is told by where it stands, at its right, and by its words, which are quiet.
                let name = div()
                    .flex()
                    .when(*closed, |name| name.text_color(on.note(cx)))
                    .child(div().w(KEY).flex_none().font_features(tabular()).child(key.clone()))
                    .child(div().min_w_0().truncate().child(title.clone()));
                dialog::row(("issue", at), on, name, Some(end.clone().into()), cx)
                    .on_click(cx.listener(move |issues, _, window, cx| {
                        issues.state.point(issue);
                        window.focus(&issues.focus, cx);
                        cx.notify();
                    }))
                    .into_any_element()
            }
            Row::Said(said) => line().text_color(colors.muted).child(said.clone()).into_any_element(),
            Row::Plain(plain) => line().text_color(tones.rest).child(plain.clone()).into_any_element(),
            Row::Key { masked, refused } => {
                let (text, color) = match (refused, masked) {
                    (Some(refused), _) => ((*refused).to_owned(), colors.error),
                    (None, Some(masked)) => (masked.clone(), colors.foreground),
                    (None, None) => (PASTE_KEY.to_owned(), tones.note),
                };
                dialog::hidden(text, color, cx).my(UNIT).into_any_element()
            }
            Row::Project { title, teams } => div()
                .flex_none()
                .px(MARGIN)
                .flex()
                .justify_between()
                .gap(UNIT * 4.)
                .line_height(LINE)
                .child(div().min_w_0().truncate().font_weight(EMPHASIS).child(title.clone()))
                .child(div().flex_none().text_size(SMALL).text_color(tones.note).child(teams.clone()))
                .into_any_element(),
            Row::Choice { at: team, name, bound, chosen } => {
                let team = *team;
                let on = dialog::lit(*chosen);
                dialog::row(("team", at), on, dialog::valued(on, *bound, name.clone(), "", cx), None, cx)
                    .on_click(cx.listener(move |issues, _, window, cx| {
                        issues.state.point(team);
                        let place = Around::of(issues.on(), cx);
                        let request = issues.state.toggle(&place.here(), issues.reachable(cx));
                        issues.asked(request, cx);
                        window.focus(&issues.focus, cx);
                        cx.notify();
                    }))
                    .into_any_element()
            }
            Row::Blank => div().flex_none().h(UNIT * 2.).into_any_element(),
        }
    }
}

impl View for Issues {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Issues)];

    fn available(&self, command: Command, cx: &App) -> bool {
        command == Command::Issues && Daemons::global(cx).reaches(Showing::global(cx).machine())
    }

    fn run(&mut self, command: Command, _window: &mut Window, cx: &mut Context<Self>) {
        if command == Command::Issues {
            cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Issues)));
        }
    }

    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(press) = keys::typed(keystroke, false) else { return true };
        if press.matches("ctrl+v") {
            if let Some(text) = cx.read_from_clipboard().and_then(|clipboard| clipboard.text()) {
                self.state.paste(&text);
            }
            cx.notify();
            return true;
        }
        let place = Around::of(self.on(), cx);
        let request = self.state.key(&press, &place.here(), self.reachable(cx));
        self.asked(request, cx);
        self.follow = true;
        cx.notify();
        true
    }

    /// Pressed again, its key puts it away, but not while the key is typed or the teams chosen, as in the terminal.
    fn key_state(&self, _cx: &App) -> KeyState {
        let opened_by = (self.state.stage() == Stage::Issues).then_some(Command::Issues);
        KeyState { opened_by, ..KeyState::default() }
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        let place = Around::of(self.on(), cx);
        self.state.keys(&place.here(), self.reachable(cx))
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) => {
                let Some(awaited) = self.state.answering(*ticket) else { return };
                match outcome {
                    Outcome::Response(Response::Linear(LinearResponse::Answered(answer))) => {
                        if let Some(next) = self.state.answered(awaited, answer.clone()) {
                            self.send(Awaited::Issues, next, cx);
                        }
                    }
                    Outcome::Dropped | Outcome::NotSent(_) => self.state.dropped(),
                    _ => {}
                }
                cx.notify();
            }
            // What is linked to the page's thread, and the page's project, show as they move.
            Heard::Notice(Notice::Changed(_)) | Heard::Shown | Heard::Link => cx.notify(),
            _ => {}
        }
    }

    fn opened(&mut self, opening: &Opening, window: &mut Window, cx: &mut Context<Self>) {
        self.let_go(cx);
        self.state.open(Showing::global(cx).machine(), matches!(opening, Opening::LinearKey));
        self.send(Awaited::Status, LinearAsk::Status, cx);
        self.reset_scroll = true;
        self.follow = false;
        self.list_shape.clear();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Put away however it went: nothing typed of the key is kept, and nothing asked is still waited for.
    fn put_away(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.let_go(cx);
    }
}

impl Feature for Issues {
    const PLACE: Place = Place::Dialog;

    fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            list: ListState::new(0, ListAlignment::Top, dialog::TALL),
            list_shape: Vec::new(),
            follow: false,
            reset_scroll: false,
            state: issues::Issues::default(),
        }
    }
}

impl gpui::EventEmitter<Ask> for Issues {}

fn row_shape(row: &Row) -> (u8, usize) {
    match row {
        Row::Loading => (0, 0),
        Row::Team(_) => (1, 0),
        Row::TeamRefused(reason) => (2, reason.len()),
        Row::NoIssues => (3, 0),
        Row::Issue { .. } => (4, 0),
        Row::Said(said) => (5, said.len()),
        Row::Plain(plain) => (6, plain.len()),
        Row::Key { .. } => (7, 0),
        Row::Project { .. } => (8, 0),
        Row::Choice { .. } => (9, 0),
        Row::Blank => (10, 0),
    }
}

impl Render for Issues {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let place = Around::of(self.on(), cx);
        let here = place.here();
        let roster = Daemons::global(cx).snapshot().roster();
        let machine = roster.several().then(|| roster.name(self.on()));
        let title = self.state.heading(&here, machine.as_deref(), &DesktopFit);
        let down = Daemons::global(cx).down_word(self.on(), cx).map(|(word, _)| word);
        let beside = self.state.beside(down).to_owned();
        let (summary, tone) = self.state.summary(&DesktopFit);
        let failed = self.state.failed(&DesktopFit);
        let rows = self.state.rows(&here, &DesktopFit);
        let chosen = rows.iter().position(Row::chosen);
        let shape: Vec<(u8, usize)> = rows.iter().map(row_shape).collect();
        if self.reset_scroll || shape != self.list_shape {
            self.list.reset_with_uniform_height(rows.len(), CHOICE);
            self.list_shape = shape;
            self.reset_scroll = false;
        }
        if std::mem::take(&mut self.follow)
            && let Some(at) = chosen
        {
            self.list.scroll_to_reveal_item(at);
        }
        let rows = Rc::new(rows);
        let render_row = cx.processor(move |issues: &mut Self, at: usize, _window, cx| {
            rows.get(at).map_or_else(|| div().into_any_element(), |row| issues.row(at, row, cx))
        });
        let head = div()
            .flex_none()
            .px(MARGIN)
            .pb(UNIT)
            .text_size(SMALL)
            .line_height(LINE)
            .text_color(look::tone(tone, cx))
            .child(summary)
            .children(failed.map(|failed| div().text_color(colors.error).child(failed)));
        let list = dialog::virtual_list(self.list.clone(), move |at, window, cx| render_row(at, window, cx));
        dialog::frame(title, Some(beside), cx).track_focus(&self.focus).child(head).child(list)
    }
}
