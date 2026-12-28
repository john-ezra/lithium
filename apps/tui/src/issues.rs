//! The personal API key shows only as dots while it is typed.

use crate::actions::Line;
use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Context, Feature, Model};
use crate::fit::{columns, cut_end, one_line, wrapped};
use crate::frame::Room;
use crate::keys::{key_named, press};
use crate::keys_line::KeysLine;
use crate::theme::toned;
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::data::{IssueLink, LinearAsk, ProjectId, ThreadId};
use lithium_client::issues::{self, Awaited, Here, LOADING, NO_ISSUES, PASTE_KEY, Request, Row, Stage};
use lithium_client::keys::{Command, DialogKind, Hint};
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::response::linear::LinearResponse;
use lithium_client::settings::Fit;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

/// The dialog, whose state and words are the client library's ([`issues::Issues`]); this draws its rows.
pub struct Issues {
    pub view: View,
    title: Text,
    status: Text,
    rows: View,
    keys: Text,
    pub named: KeysLine,
    room: Room,
    state: issues::Issues<Ticket>,
    window: Window<usize>,
}

/// How the terminal sets a name on one line, and a reason over the lines `inside` holds.
struct TerminalFit<'a> {
    app: &'a App,
    inside: usize,
}

impl Fit for TerminalFit<'_> {
    fn one_line(&self, text: &str) -> String {
        one_line(self.app, text)
    }

    fn wrapped(&self, text: &str) -> Vec<String> {
        wrapped(self.app, text, self.inside)
    }
}

impl Issues {
    pub fn shows_key(&self) -> bool {
        self.state.shows_key()
    }

    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let view = dialog::content(app, &title, Some(&status), &rows, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self { view, title, status, rows, keys, named, room: room.clone(), state: issues::Issues::default(), window }
    }

    /// Of the daemon on `on`, whom it asks how the connection stands once it shows.
    pub fn show(&mut self, on: Machine) {
        self.state.open(on, false);
        self.view.visible(true);
    }

    /// Key entry uses the local daemon, including on a page from another machine.
    pub fn show_key(&mut self, on: Machine) {
        self.state.open(on, true);
        self.view.visible(true);
    }

    /// The ask it replaces as the latest of its kind is let go.
    fn send(&mut self, awaited: Awaited, ask: LinearAsk, cx: &mut dyn Context) {
        let ticket = cx.daemons().ask_linear(self.state.on(), ask).ok();
        if let Some(ticket) = ticket {
            cx.hear(ticket);
        }
        if let Some(replaced) = self.state.sending(awaited, ticket) {
            cx.stop_hearing(replaced);
        }
    }

    pub fn draw(&mut self, app: &App, here: &Here, machine: Option<&str>, down: Option<&str>, reachable: bool) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, Some(&self.status), &self.keys);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let fit = TerminalFit { app, inside: inside.saturating_sub(1) };
        let heading = self.state.heading(here, machine, &fit);
        let state = cut_end(app, self.state.beside(down), inside);
        let room = inside.saturating_sub(columns(app, &state) + usize::from(!state.is_empty()));
        self.title.set_text(cut_end(app, &heading, room));
        self.status.set_text(state);
        let (summary, tone) = self.state.summary(&fit);
        let mut lines = vec![Line::text(cut_end(app, &format!(" {summary}"), inside), toned(&theme, tone))];
        if let Some(failed) = self.state.failed(&fit) {
            lines.push(Line::text(cut_end(app, &format!(" {failed}"), inside), theme.error));
        }
        lines.push(Line::blank());
        let rows = self.state.rows(here, &fit);
        let chosen = rows.iter().position(Row::chosen);
        let mark = rows.iter().find_map(|row| match row {
            Row::Issue { at, chosen: true, .. } | Row::Choice { at, chosen: true, .. } => Some(*at),
            _ => None,
        });
        let body: Vec<Line> = rows.into_iter().map(|row| Self::line(app, row, inside)).collect();
        self.keys.set_text(self.named.row(app, self.state.keys(here, reachable), usize::from(width)));
        let room = usize::from(height).saturating_sub(1 + self.named.rows());
        let rows = room.saturating_sub(lines.len()).max(1);
        let shown = self.window.show(body.len(), rows, chosen.map(|chosen| (mark.unwrap_or(0), chosen..chosen + 1)));
        lines.extend(body.into_iter().skip(shown.start).take(shown.len()));
        self.rows.clear();
        for line in lines.into_iter().take(room) {
            self.rows.add(&line.show(app, &self.window));
        }
    }

    fn line(app: &App, row: Row, inside: usize) -> Line {
        let theme = app.theme();
        let text = |text: String, color| Line::text(cut_end(app, &text, inside), color);
        match row {
            Row::Loading => text(format!(" {LOADING}"), theme.muted),
            Row::Team(name) => text(format!(" {name}"), theme.muted),
            Row::TeamRefused(reason) => text(format!("   {reason}"), theme.error),
            Row::NoIssues => text(format!("   {NO_ISSUES}"), theme.muted),
            Row::Issue { at, key, title, end, closed, chosen } => {
                let mark = if chosen { "›" } else { " " };
                let glyph = if closed { "●" } else { "○" };
                let lead = format!(" {mark} {glyph} {key:<9}");
                let room = inside.saturating_sub(columns(app, &lead) + columns(app, &end) + 2);
                let line = format!("{lead}{}", cut_end(app, &title, room));
                let color = if closed { theme.muted } else { theme.foreground };
                Line::text(line, color).ending(Some(&end), theme.muted).marked(at).chosen(chosen)
            }
            Row::Said(said) => text(format!(" {said}"), theme.muted),
            Row::Plain(plain) => text(format!(" {plain}"), theme.foreground),
            Row::Key { masked: _, refused: Some(refused) } => text(format!(" › {refused}"), theme.error),
            Row::Key { masked: Some(masked), refused: None } => text(format!(" › {masked}"), theme.foreground),
            Row::Key { masked: None, refused: None } => text(format!(" › {PASTE_KEY}"), theme.muted),
            Row::Project { title, teams } => {
                text(format!(" {title}"), theme.foreground).ending(Some(&teams), theme.muted)
            }
            Row::Choice { at, name, bound, chosen } => {
                let mark = if chosen { "›" } else { " " };
                let check = if bound { "[x]" } else { "[ ]" };
                text(format!("   {mark} {check} {name}"), theme.foreground).marked(at).chosen(chosen)
            }
            Row::Blank => Line::blank(),
        }
    }
}

impl Issues {
    /// What the screen does once the dialog has asked something, of the user's key or the daemon's answer.
    fn asked(&mut self, asked: Option<Request>, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        match asked {
            Some(Request::Back) if self.state.shows_key() => DialogOutcome::Settings(None),
            Some(Request::Back) => DialogOutcome::Close,
            Some(Request::Ask(awaited, ask)) => {
                self.send(awaited, ask, around);
                DialogOutcome::Took
            }
            Some(Request::Start { project, text }) => {
                match around.list().on(self.state.on()).project(project).map(|project| project.folder.clone()) {
                    Some(folder) => DialogOutcome::New { machine: self.state.on(), folder, text: Some(text) },
                    None => DialogOutcome::Took,
                }
            }
            None => DialogOutcome::Took,
        }
    }
}

/// The thread shown, the issues linked to it, and the project of the page.
fn here_of(around: &dyn DialogSurroundings) -> (Option<ThreadId>, Vec<IssueLink>, Option<(ProjectId, String)>) {
    let (on, list) = (around.on(), around.list());
    let (folder, _, project) = around.here();
    let project = project.map(|project| project.id);
    let project = project.or_else(|| list.read().project_in(on, &folder).map(|project| project.id));
    let on_machine = list.on(on);
    let project = project.and_then(|id| Some((id, on_machine.project_title(id)?)));
    let thread = around.thread();
    let linked = thread.as_ref().map(|thread| thread.issues.clone()).unwrap_or_default();
    (thread.map(|thread| thread.id), linked, project)
}

impl Dialog for Issues {
    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in the issues", self.named.all())
    }

    fn opened_by(&self) -> Option<Command> {
        Some(Command::Issues)
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        self.send(Awaited::Status, LinearAsk::Status, around);
        Dialog::draw(self, app, around);
    }

    fn hide(&mut self) {
        self.view.visible(false);
        self.state.hide();
    }

    fn hidden(&mut self, _: &App, around: &mut dyn DialogSurroundings) {
        for ticket in self.state.let_go() {
            around.stop_hearing(ticket);
        }
    }

    fn key(&mut self, _: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let (thread, linked, project) = here_of(around);
        let project = project.as_ref().map(|(id, title)| (*id, title.as_str()));
        let here = Here { thread, linked: &linked, project, starts: !around.starting() };
        let asked = match back && self.state.stage() == Stage::Issues {
            true => Some(Request::Back),
            false => self.state.key(
                &press(key),
                &here,
                if self.state.shows_key() { around.up(self.state.on()) } else { around.reachable() },
            ),
        };
        self.asked(asked, around)
    }

    /// On an issue it puts the mark and no more, since each of the keys named does something else with it; on a team it
    /// then does what space does there.
    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        let at = self.window.pointed(row)?;
        match self.state.stage() {
            Stage::Key => return None,
            Stage::Issues => self.state.point(at),
            Stage::Teams { .. } => {
                self.state.point(at);
                return key_named("space").map(PointerAction::Press);
            }
        }
        Some(PointerAction::Marked)
    }

    fn paste(&mut self, _: &App, text: &str, _: &mut dyn DialogSurroundings) -> DialogOutcome {
        self.state.paste(text);
        DialogOutcome::Took
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        let (thread, linked, project) = here_of(around);
        let project = project.as_ref().map(|(id, title)| (*id, title.as_str()));
        let here = Here { thread, linked: &linked, project, starts: !around.starting() };
        let machine = around.machine_named(app, self.state.on());
        let (down, reachable) = if self.state.shows_key() {
            let up = around.up(self.state.on());
            ((!up).then_some("offline"), up)
        } else {
            (around.down(), around.reachable())
        };
        Issues::draw(self, app, &here, machine.as_deref(), down, reachable);
    }
}

/// It draws from more than any one part, the issues linked to the thread shown among them, so the screen draws it again
/// whenever anything moved.
impl Feature for Issues {
    fn available(&self, _: &App, _: Command, model: &Model) -> bool {
        model.reachable()
    }

    fn run(&mut self, _: &App, _: Command, cx: &mut dyn Context) {
        self.show(cx.model().on());
        cx.cover(DialogKind::Issues);
    }

    /// Only an answer to an ask still waited on is heard.
    fn heard(&mut self, _: &App, ticket: Ticket, _: Machine, answer: Answer, cx: &mut dyn Context) {
        let Some(awaited) = self.state.answering(ticket) else { return };
        match answer {
            Answer::Response(Response::Linear(LinearResponse::Answered(answer))) => {
                if let Some(next) = self.state.answered(awaited, answer) {
                    self.send(Awaited::Issues, next, cx);
                }
            }
            Answer::Response(_) => {}
            Answer::Dropped => self.state.dropped(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use lithium_client::data::{IssueListState, IssueRow, LinearAnswer, LinearStatus, TeamIssues};
    use lithium_protocol::request;
    use lithium_protocol::{Binding, ClientMessage, Team};
    use opentui::testing::TestApp;
    use std::cell::RefCell;

    const KEY: &str = "lin_api_stand_in_0123456789";

    fn answer(app: &TestApp, sent: &RefCell<Vec<ClientMessage>>, answer: LinearAnswer) -> String {
        let Some(ClientMessage::Linear(request::Linear { .. })) = sent.borrow().last().cloned() else {
            panic!("not asked")
        };
        let request = request_of(|asked| matches!(asked, ClientMessage::Linear(request::Linear { .. })));
        app.proxy().send(lithium_testing::reply(request, Ok(answer))).unwrap();
        settled(app)
    }

    fn asked(sent: &RefCell<Vec<ClientMessage>>) -> LinearAsk {
        match sent.borrow().last().cloned() {
            Some(ClientMessage::Linear(request::Linear { ask, .. })) => ask,
            other => panic!("not asked of Linear: {other:?}"),
        }
    }

    #[test]
    fn the_key_shows_only_as_dots_and_an_issue_chosen_links_to_the_thread_shown() {
        let (app, sent) = listing(100, 24, threads());
        in_settings(&app, &["Group", "Linear"]);
        assert_eq!(asked(&sent), LinearAsk::Status);
        answer(&app, &sent, LinearAnswer::Status { status: LinearStatus::default() });
        app.paste(KEY);
        let typed = settled(&app);
        assert!(typed.contains(&"•".repeat(KEY.len())) && !typed.contains(KEY), "{typed}");
        app.press("enter");
        assert_eq!(asked(&sent), LinearAsk::Connect { key: KEY.to_owned() });
        (0..3).for_each(|_| app.press("escape"));
        crate::testing::shortcut(&app, "p i");
        settled(&app);
        assert_eq!(asked(&sent), LinearAsk::Status);
        let project = project_of(PROJECT);
        let status = LinearStatus {
            connected: true,
            account: Some("ada".to_owned()),
            workspace: Some("stand-in".to_owned()),
            detail: None,
            teams: vec![Team { key: "ENG".to_owned(), name: "Engineering".to_owned() }],
            bindings: vec![Binding { project, teams: vec!["ENG".to_owned()] }],
        };
        answer(&app, &sent, LinearAnswer::Status { status });
        assert_eq!(asked(&sent), LinearAsk::Issues { state: IssueListState::Open });
        let issue = IssueRow {
            key: "ENG-7".to_owned(),
            title: "The flaky test".to_owned(),
            url: "https://linear.app/stand-in/issue/ENG-7".to_owned(),
            state: "Todo".to_owned(),
            closed: false,
            assignee: None,
            updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
        };
        let teams = vec![TeamIssues { team: "ENG".to_owned(), project, issues: vec![issue.clone()], error: None }];
        let listed = answer(&app, &sent, LinearAnswer::Issues { teams });
        assert!(listed.contains("ENG-7") && !listed.contains(KEY), "{listed}");
        app.press("l");
        assert_eq!(asked(&sent), LinearAsk::Link { thread: THREAD, project, team: "ENG".to_owned(), issue });
    }
}
