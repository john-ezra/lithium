//! The personal API key shows only as dots while it is typed.

use crate::actions::Line;
use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogKind, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Context, Feature, Model};
use crate::fit::{columns, cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys::key_named;
use crate::keys::{Command, Hint};
use crate::keys_line::KeysLine;
use crate::window::Window;
use lithium_client::change::{Change, ThreadChange};
use lithium_client::daemons::Ticket;
use lithium_client::data::{
    Binding, IssueLink, IssueListState, IssueRow, LinearAnswer, LinearAsk, LinearStatus, ProjectId, TeamIssues,
    ThreadId,
};
use lithium_client::link::DROPPED;
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::response::linear::LinearResponse;
use opentui::input::{KeyCode, KeyEvent, Modifiers};
use opentui::native::WrapMode;
use opentui::prelude::*;

#[derive(Debug, PartialEq, Eq)]
pub enum IssuesRequest {
    Back,
    Ask(Awaited, LinearAsk),
    Start { project: ProjectId, text: String },
}

/// Which of the asks whose answers are taken an ask is the latest of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Awaited {
    Status,
    Issues,
    Link,
}

pub struct IssuesContext<'a> {
    pub thread: Option<ThreadId>,
    pub linked: &'a [IssueLink],
    pub project: Option<(ProjectId, &'a str)>,
    /// Not while a new thread being started keeps the page.
    pub starts: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Issues,
    Key,
    Teams { cursor: usize },
}

const KEY_HELP: &str = "https://linear.app/settings/account/security";

pub struct Issues {
    pub view: View,
    title: Text,
    status: Text,
    rows: View,
    keys: Text,
    pub named: KeysLine,
    room: Room,
    stage: Stage,
    said: Option<LinearStatus>,
    listed: Option<Vec<TeamIssues>>,
    /// Counted through every team's issues.
    cursor: usize,
    window: Window<usize>,
    /// Nothing draws it but as dots, and it goes once it is sent.
    typed: String,
    /// The latest ask whose answer says how the connection stands, the latest for the issues, and the latest link, each
    /// until it is answered or let go; an answer to any other is ignored.
    asked: Option<Ticket>,
    listing: Option<Ticket>,
    linking: Option<Ticket>,
    /// Until the next ask.
    failed: Option<String>,
    /// Whose daemon holds the connection to Linear shown.
    on: Machine,
}

impl Issues {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let view = dialog::content(app, &title, Some(&status), &rows, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self {
            view,
            title,
            status,
            rows,
            keys,
            named,
            room: room.clone(),
            stage: Stage::Issues,
            said: None,
            listed: None,
            cursor: 0,
            window,
            typed: String::new(),
            asked: None,
            listing: None,
            linking: None,
            failed: None,
            on: Machine::HERE,
        }
    }

    /// Of the daemon on `on`, whom it asks how the connection stands once it shows.
    pub fn show(&mut self, on: Machine) {
        self.open(on, Stage::Issues);
    }

    /// At the key that connects Linear, of the daemon on `on`.
    pub fn show_key(&mut self, on: Machine) {
        self.open(on, Stage::Key);
    }

    /// Forgetting what another daemon said.
    fn open(&mut self, on: Machine, stage: Stage) {
        if std::mem::replace(&mut self.on, on) != on {
            (self.said, self.listed, self.cursor) = (None, None, 0);
        }
        self.view.visible(true);
        self.stage = stage;
        self.failed = None;
    }

    pub fn shows_key(&self) -> bool {
        self.stage == Stage::Key
    }

    fn waiting(&self) -> bool {
        [self.asked, self.listing, self.linking].iter().any(Option::is_some)
    }

    fn latest(&mut self, awaited: Awaited) -> &mut Option<Ticket> {
        match awaited {
            Awaited::Status => &mut self.asked,
            Awaited::Issues => &mut self.listing,
            Awaited::Link => &mut self.linking,
        }
    }

    /// Which of the asks still waited on the ticket is of.
    fn awaited(&self, ticket: Ticket) -> Option<Awaited> {
        let latest = [(Awaited::Status, self.asked), (Awaited::Issues, self.listing), (Awaited::Link, self.linking)];
        latest.into_iter().find_map(|(awaited, latest)| (latest == Some(ticket)).then_some(awaited))
    }

    /// The ask it replaces as the latest of its kind is let go.
    fn send(&mut self, awaited: Awaited, ask: LinearAsk, cx: &mut dyn Context) {
        let ticket = cx.daemons().ask_linear(self.on, ask).ok();
        if let Some(ticket) = ticket {
            cx.hear(ticket);
        }
        if let Some(replaced) = std::mem::replace(self.latest(awaited), ticket) {
            cx.stop_hearing(replaced);
        }
        if ticket.is_none() {
            self.failed = Some(DROPPED.to_owned());
        }
    }

    fn answered(&mut self, awaited: Awaited, answer: Result<LinearAnswer, String>, cx: &mut dyn Context) {
        match answer {
            Ok(LinearAnswer::Status { status }) if awaited == Awaited::Status => {
                let listing = status.account.is_some() && !status.bindings.is_empty();
                self.said = Some(status);
                self.failed = None;
                if listing {
                    self.send(Awaited::Issues, LinearAsk::Issues { state: IssueListState::Open }, cx);
                    return;
                }
                self.listed = Some(Vec::new());
            }
            Ok(LinearAnswer::Issues { teams }) if awaited == Awaited::Issues => {
                self.listed = Some(teams);
                self.cursor = self.cursor.min(self.rows_listed().len().saturating_sub(1));
            }
            Err(reason) => self.failed = Some(reason),
            Ok(_) => {}
        }
    }

    fn connected(&self) -> bool {
        self.said.as_ref().is_some_and(|said| said.account.is_some())
    }

    fn rows_listed(&self) -> Vec<(&TeamIssues, &IssueRow)> {
        let teams = self.listed.iter().flatten();
        teams.flat_map(|team| team.issues.iter().map(move |issue| (team, issue))).collect()
    }

    /// The first is where agents file new ones.
    fn bound(&self, project: ProjectId) -> Vec<String> {
        let bindings = self.said.iter().flat_map(|said| &said.bindings);
        bindings.filter(|binding| binding.project == project).flat_map(|binding| binding.teams.clone()).collect()
    }

    pub fn key(&mut self, key: &KeyEvent, here: &IssuesContext, reachable: bool, back: bool) -> Option<IssuesRequest> {
        match self.stage {
            Stage::Key => self.key_typed(key, reachable),
            Stage::Teams { cursor } => self.team_key(key, here, cursor, reachable),
            Stage::Issues => self.issue_key(key, here, reachable, back),
        }
    }

    fn key_typed(&mut self, key: &KeyEvent, reachable: bool) -> Option<IssuesRequest> {
        if key.matches("escape") {
            self.typed.clear();
            return Some(IssuesRequest::Back);
        }
        if key.matches("enter") {
            if !reachable || self.typed.trim().is_empty() {
                return None;
            }
            let key = std::mem::take(&mut self.typed).trim().to_owned();
            return Some(status_ask(LinearAsk::Connect { key }));
        }
        match key.code {
            KeyCode::Backspace => {
                self.typed.pop();
            }
            KeyCode::Char(character)
                if !key.modifiers.contains(Modifiers::CTRL) && !key.modifiers.contains(Modifiers::ALT) =>
            {
                self.typed.push(character);
            }
            _ => {}
        }
        None
    }

    fn team_key(
        &mut self,
        key: &KeyEvent,
        here: &IssuesContext,
        cursor: usize,
        reachable: bool,
    ) -> Option<IssuesRequest> {
        let teams = self.said.as_ref().map_or(0, |said| said.teams.len());
        if key.matches("escape") || key.matches("enter") {
            self.stage = Stage::Issues;
            return None;
        }
        if key.matches("up") {
            self.stage = Stage::Teams { cursor: cursor.saturating_sub(1) };
        }
        if key.matches("down") {
            self.stage = Stage::Teams { cursor: (cursor + 1).min(teams.saturating_sub(1)) };
        }
        let (Some((project, _)), true) = (here.project, key.matches("space") && reachable) else { return None };
        let team = self.said.as_ref()?.teams.get(cursor)?.key.clone();
        let mut bound = self.bound(project);
        match bound.iter().position(|held| held.eq_ignore_ascii_case(&team)) {
            Some(at) => {
                bound.remove(at);
            }
            None => bound.push(team),
        }
        // Shown so at once, before the daemon has kept it.
        if let Some(said) = &mut self.said {
            said.bindings.retain(|binding| binding.project != project);
            if !bound.is_empty() {
                said.bindings.push(Binding { project, teams: bound.clone() });
            }
        }
        Some(status_ask(LinearAsk::Bind { project, teams: bound }))
    }

    fn issue_key(
        &mut self,
        key: &KeyEvent,
        here: &IssuesContext,
        reachable: bool,
        back: bool,
    ) -> Option<IssuesRequest> {
        if key.matches("escape") || back {
            return Some(IssuesRequest::Back);
        }
        let count = self.rows_listed().len();
        if key.matches("up") {
            self.cursor = self.cursor.saturating_sub(1);
        }
        if key.matches("down") {
            self.cursor = (self.cursor + 1).min(count.saturating_sub(1));
        }
        if !reachable {
            return None;
        }
        let connected = self.said.as_ref().is_some_and(|said| said.connected);
        match () {
            () if key.matches("r") => return Some(status_ask(LinearAsk::Status)),
            () if key.matches("x") && connected => return Some(status_ask(LinearAsk::Disconnect)),
            () if key.matches("t") && self.connected() && here.project.is_some() => {
                self.stage = Stage::Teams { cursor: 0 };
                self.window.to_first();
            }
            () if key.matches("l") => return self.link(here),
            () if key.matches("n") && here.starts => {
                let (team, issue) = self.rows_listed().get(self.cursor).copied()?;
                let text = format!("{} {}\n{}", issue.key, issue.title, issue.url);
                return Some(IssuesRequest::Start { project: team.project, text });
            }
            () => {}
        }
        None
    }

    fn link(&mut self, here: &IssuesContext) -> Option<IssuesRequest> {
        let thread = here.thread?;
        let (team, issue) = self.rows_listed().get(self.cursor).copied()?;
        let (team, issue) = (team.clone(), issue.clone());
        let ask = match here.linked.iter().find(|link| link.names(&team.team, &issue.key)) {
            Some(link) => LinearAsk::Unlink { thread, team: link.team.clone(), key: link.key.clone() },
            None => LinearAsk::Link { thread, project: team.project, team: team.team, issue },
        };
        Some(IssuesRequest::Ask(Awaited::Link, ask))
    }

    pub fn draw(
        &mut self,
        app: &App,
        here: &IssuesContext,
        machine: Option<&str>,
        down: Option<&str>,
        reachable: bool,
    ) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, Some(&self.status), &self.keys);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let heading = match self.stage {
            Stage::Issues => "Issues".to_owned(),
            Stage::Key => "Linear · Personal API key".to_owned(),
            Stage::Teams { .. } => match here.project {
                Some((_, title)) => format!("Linear · {}", one_line(app, title)),
                None => "Linear".to_owned(),
            },
        };
        let heading = match machine {
            Some(machine) => format!("{heading} on {machine}"),
            None => heading,
        };
        let state = cut_end(app, down.unwrap_or(if self.waiting() { "asking" } else { "" }), inside);
        let room = inside.saturating_sub(columns(app, &state) + usize::from(!state.is_empty()));
        self.title.set_text(cut_end(app, &heading, room));
        self.status.set_text(state);
        let mut lines = vec![self.summary_line(app, inside)];
        if let Some(failed) = &self.failed {
            lines.push(Line::text(cut_end(app, &format!(" {}", shown_reason(app, failed)), inside), theme.error));
        }
        lines.push(Line::blank());
        let (body, chosen, mark) = match self.stage {
            Stage::Issues => {
                let (body, chosen) = self.issue_lines(app, here, inside);
                (body, chosen, self.cursor)
            }
            Stage::Key => (self.key_lines(app, inside), None, 0),
            Stage::Teams { cursor } => {
                let (body, chosen) = self.team_lines(app, here, cursor, inside);
                (body, chosen, cursor)
            }
        };
        self.keys.set_text(self.named.row(app, self.key_names(here, reachable), usize::from(width)));
        let room = usize::from(height).saturating_sub(1 + self.named.rows());
        let rows = room.saturating_sub(lines.len()).max(1);
        let shown = self.window.show(body.len(), rows, chosen.map(|chosen| (mark, chosen..chosen + 1)));
        lines.extend(body.into_iter().skip(shown.start).take(shown.len()));
        self.rows.clear();
        for line in lines.into_iter().take(room) {
            self.rows.add(&line.show(app, &self.window));
        }
    }

    fn summary_line(&self, app: &App, inside: usize) -> Line {
        let theme = app.theme();
        let Some(said) = &self.said else { return Line::text(" Linear", theme.muted) };
        let workspace = said.workspace.as_deref().map(|workspace| format!(" · {}", one_line(app, workspace)));
        let summary = match (&said.account, said.connected) {
            (_, false) if self.stage == Stage::Key => "Not connected.".to_owned(),
            (_, false) => "Not connected. Add a key in Settings · Source control & issues.".to_owned(),
            (None, true) => said.detail.clone().unwrap_or_else(|| "The saved credential was rejected.".to_owned()),
            (Some(account), true) => {
                let account = one_line(app, account);
                match said.bindings.len() {
                    0 => format!(
                        "Connected as {account} · no projects linked yet. Pick a team for a project to list its \
                         issues."
                    ),
                    1 => format!("Connected as {account} · 1 project linked"),
                    linked => format!("Connected as {account} · {linked} projects linked"),
                }
            }
        };
        let color = if said.connected && said.account.is_none() { theme.error } else { theme.muted };
        let text = format!(" Linear{} · {}", workspace.unwrap_or_default(), shown_reason(app, &summary));
        Line::text(cut_end(app, &text, inside), color)
    }

    fn issue_lines(&self, app: &App, here: &IssuesContext, inside: usize) -> (Vec<Line>, Option<usize>) {
        let theme = app.theme();
        let mut lines = Vec::new();
        let Some(listed) = &self.listed else {
            return (vec![Line::text(" Loading…", theme.muted)], None);
        };
        let names = self.said.iter().flat_map(|said| &said.teams);
        let (mut at, mut chosen) = (0, None);
        for team in listed {
            let name = names.clone().find(|named| named.key.eq_ignore_ascii_case(&team.team));
            let heading = match name {
                Some(named) => format!(" {} ({})", one_line(app, &named.name), team.team),
                None => format!(" {}", team.team),
            };
            lines.push(Line::text(cut_end(app, &heading, inside), theme.muted));
            if let Some(error) = &team.error {
                lines.push(Line::text(cut_end(app, &format!("   {}", shown_reason(app, error)), inside), theme.error));
            } else if team.issues.is_empty() {
                lines.push(Line::text("   No issues under these filters.", theme.muted));
            }
            for issue in &team.issues {
                let mark = if at == self.cursor { "›" } else { " " };
                chosen = chosen.or((at == self.cursor).then_some(lines.len()));
                let glyph = if issue.closed { "●" } else { "○" };
                let linked = here.linked.iter().any(|link| link.names(&team.team, &issue.key));
                let state = one_line(app, &issue.state);
                let end = if linked { format!("{state} · linked") } else { state };
                let lead = format!(" {mark} {glyph} {:<9}", one_line(app, &issue.key));
                let room = inside.saturating_sub(columns(app, &lead) + columns(app, &end) + 2);
                let text = format!("{lead}{}", cut_end(app, &one_line(app, &issue.title), room));
                let color = if issue.closed { theme.muted } else { theme.foreground };
                let line = Line::text(text, color).ending(Some(&end), theme.muted);
                lines.push(line.marked(at).chosen(at == self.cursor));
                at += 1;
            }
            lines.push(Line::blank());
        }
        (lines, chosen)
    }

    fn key_lines(&self, app: &App, inside: usize) -> Vec<Line> {
        let theme = app.theme();
        let dots = "•".repeat(self.typed.chars().count());
        let typed = if dots.is_empty() { "Paste or type the key".to_owned() } else { dots };
        let color = if self.typed.is_empty() { theme.muted } else { theme.foreground };
        vec![
            Line::text(" Personal API key", theme.foreground),
            Line::text(cut_end(app, &format!(" Stored on the server. Create one: {KEY_HELP}"), inside), theme.muted),
            Line::blank(),
            Line::text(cut_end(app, &format!(" › {typed}"), inside), color),
        ]
    }

    fn team_lines(&self, app: &App, here: &IssuesContext, cursor: usize, inside: usize) -> (Vec<Line>, Option<usize>) {
        let theme = app.theme();
        let said = "Pick one or more Linear teams for each project. Their issues list beside the repository's own, and \
                    agents file new issues in the first one unless asked for another.";
        let mut lines: Vec<Line> = wrapped(app, said, inside.saturating_sub(1))
            .into_iter()
            .map(|line| Line::text(format!(" {line}"), theme.muted))
            .collect();
        lines.push(Line::blank());
        let bound = here.project.map(|(project, _)| self.bound(project)).unwrap_or_default();
        let teams: Vec<_> = self.said.iter().flat_map(|said| &said.teams).collect();
        let name = |key: &String| {
            let named = teams.iter().find(|team| team.key.eq_ignore_ascii_case(key));
            named.map_or_else(|| key.clone(), |team| one_line(app, &team.name))
        };
        // In the order agents file new issues by.
        let value = if bound.is_empty() {
            "Not bound".to_owned()
        } else {
            bound.iter().map(name).collect::<Vec<_>>().join(", ")
        };
        let title = here.project.map(|(_, title)| one_line(app, title)).unwrap_or_default();
        lines.push(
            Line::text(cut_end(app, &format!(" {title}"), inside), theme.foreground).ending(Some(&value), theme.muted),
        );
        let chosen = lines.len() + cursor;
        for (at, team) in teams.iter().enumerate() {
            let mark = if at == cursor { "›" } else { " " };
            let check = if bound.iter().any(|held| held.eq_ignore_ascii_case(&team.key)) { "[x]" } else { "[ ]" };
            let text = format!("   {mark} {check} {} ({})", one_line(app, &team.name), team.key);
            lines.push(Line::text(cut_end(app, &text, inside), theme.foreground).marked(at).chosen(at == cursor));
        }
        (lines, Some(chosen))
    }

    fn key_names(&self, here: &IssuesContext, reachable: bool) -> Vec<Hint> {
        let connected = self.said.as_ref().is_some_and(|said| said.connected);
        let chosen = self.rows_listed().get(self.cursor).map(|(team, issue)| (team.team.clone(), issue.key.clone()));
        match self.stage {
            Stage::Key => [
                (reachable && !self.typed.is_empty()).then_some(Hint::own("enter", "connect")),
                Some(Hint::own("esc", "back")),
                Some(Hint::own("ctrl+c", "quit")),
            ]
            .into_iter()
            .flatten()
            .collect(),
            Stage::Teams { .. } => [
                Some(Hint::own("↑↓", "team")),
                reachable.then_some(Hint::own("space", "bind")),
                Some(Hint::own("esc", "done")),
                Some(Hint::own("ctrl+c", "quit")),
            ]
            .into_iter()
            .flatten()
            .collect(),
            Stage::Issues => {
                let linked =
                    chosen.as_ref().is_some_and(|(team, key)| here.linked.iter().any(|link| link.names(team, key)));
                [
                    chosen.is_some().then_some(Hint::own("↑↓", "issue")),
                    (reachable && chosen.is_some() && here.thread.is_some()).then_some(if linked {
                        Hint::own("l", "unlink")
                    } else {
                        Hint::own("l", "link")
                    }),
                    (reachable && chosen.is_some() && here.starts).then_some(Hint::own("n", "new thread")),
                    (reachable && self.connected() && here.project.is_some()).then_some(Hint::own("t", "teams")),
                    reachable.then_some(Hint::own("r", "refresh")),
                    (reachable && connected).then_some(Hint::own("x", "disconnect")),
                    Some(Hint::own("esc", "back")),
                    Some(Hint::own("ctrl+c", "quit")),
                ]
                .into_iter()
                .flatten()
                .collect()
            }
        }
    }
}

fn status_ask(ask: LinearAsk) -> IssuesRequest {
    IssuesRequest::Ask(Awaited::Status, ask)
}

pub fn badge(links: &[IssueLink]) -> String {
    match links {
        [] => String::new(),
        [link] => link.display_key.clone(),
        links => format!("{} issues", links.len()),
    }
}

impl Issues {
    /// What the screen does once the dialog has asked something, of the user's key or the daemon's answer.
    fn asked(&mut self, asked: Option<IssuesRequest>, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        match asked {
            Some(IssuesRequest::Back) if self.shows_key() => DialogOutcome::Settings(None),
            Some(IssuesRequest::Back) => DialogOutcome::Close,
            Some(IssuesRequest::Ask(awaited, ask)) => {
                self.send(awaited, ask, around);
                DialogOutcome::Took
            }
            Some(IssuesRequest::Start { project, text }) => {
                match around.list().on(self.on).project(project).map(|project| project.folder.clone()) {
                    Some(folder) => DialogOutcome::New { machine: self.on, folder, text: Some(text) },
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
    let project = project.and_then(|id| on_machine.project(id));
    let project = project.map(|project| (project.id, project.title.clone()));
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

    fn feature(&self) -> Option<&dyn Feature> {
        Some(self)
    }

    fn feature_mut(&mut self) -> Option<&mut dyn Feature> {
        Some(self)
    }

    fn hide(&mut self) {
        self.view.visible(false);
        self.typed.clear();
    }

    fn hidden(&mut self, _: &App, around: &mut dyn DialogSurroundings) {
        for latest in [&mut self.asked, &mut self.listing, &mut self.linking] {
            if let Some(ticket) = latest.take() {
                around.stop_hearing(ticket);
            }
        }
    }

    fn key(&mut self, _: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let (thread, linked, project) = here_of(around);
        let project = project.as_ref().map(|(id, title)| (*id, title.as_str()));
        let here = IssuesContext { thread, linked: &linked, project, starts: !around.starting() };
        let asked = Issues::key(self, key, &here, around.reachable(), back);
        self.asked(asked, around)
    }

    /// On an issue it puts the mark and no more, since each of the keys named does something else with it; on a team it
    /// then does what space does there.
    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        let at = self.window.pointed(row)?;
        match self.stage {
            Stage::Issues => self.cursor = at,
            Stage::Teams { .. } => {
                self.stage = Stage::Teams { cursor: at };
                return key_named("space").map(PointerAction::Press);
            }
            Stage::Key => return None,
        }
        Some(PointerAction::Marked)
    }

    fn paste(&mut self, _: &App, text: &str) -> DialogOutcome {
        if self.stage == Stage::Key {
            self.typed.extend(text.chars().filter(|character| !character.is_control()));
        }
        DialogOutcome::Took
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        let (thread, linked, project) = here_of(around);
        let project = project.as_ref().map(|(id, title)| (*id, title.as_str()));
        let here = IssuesContext { thread, linked: &linked, project, starts: !around.starting() };
        let machine = around.machine_named(app, self.on);
        Issues::draw(self, app, &here, machine.as_deref(), around.down(), around.reachable());
    }
}

impl Feature for Issues {
    fn available(&self, _: &App, _: Command, model: &Model) -> bool {
        model.reachable()
    }

    fn run(&mut self, _: &App, _: Command, cx: &mut dyn Context) {
        self.show(cx.model().on());
        cx.cover(DialogKind::Issues);
    }

    fn changed(&mut self, _: &App, change: &Change, cx: &mut dyn Context) -> bool {
        let &Change::Thread { at, change: ThreadChange::Issues } = change else { return false };
        cx.model().shown() == Some(at)
    }

    /// Only an answer to an ask still waited on is heard.
    fn heard(&mut self, _: &App, ticket: Ticket, _: Machine, answer: Answer, cx: &mut dyn Context) {
        let Some(awaited) = self.awaited(ticket) else { return };
        *self.latest(awaited) = None;
        match answer {
            Answer::Response(Response::Linear(LinearResponse::Answered(answer))) => self.answered(awaited, answer, cx),
            Answer::Response(_) => {}
            Answer::Dropped => self.failed = Some(DROPPED.to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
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
        in_settings(&app, &["Source control & issues"]);
        assert_eq!(asked(&sent), LinearAsk::Status);
        answer(&app, &sent, LinearAnswer::Status { status: LinearStatus::default() });
        app.paste(KEY);
        let typed = settled(&app);
        assert!(typed.contains(&"•".repeat(KEY.len())) && !typed.contains(KEY), "{typed}");
        app.press("enter");
        assert_eq!(asked(&sent), LinearAsk::Connect { key: KEY.to_owned() });
        (0..2).for_each(|_| app.press("escape"));
        app.press("alt+i");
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
