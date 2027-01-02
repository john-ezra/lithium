//! The chooser as the terminal draws it. What it lists, what a choice takes, and when it opens are the client
//! library's, in [`lithium_client::chooser`]; this holds what is typed where it searches, draws its rows, takes its
//! keys, and carries out what it took.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOpen, DialogOutcome, DialogSurroundings};
use crate::feature::{self, Answer, Ask, Context, Feature, SaidIn};
use crate::fit::{columns, cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys_line::KeysLine;
use crate::theme::Themed;
use crate::window::Window;
use lithium_client::chooser::{self, Facts, Row, Subject, Taken};
use lithium_client::daemons::{DaemonOffer, Ticket};
use lithium_client::data::{BranchList, GitStanding, ProjectId, RuntimeMode, Selection, Thread};
use lithium_client::keys::{Command, Hint};
use lithium_client::link::DROPPED;
use lithium_client::machine::{FolderAt, Machine, ProjectAt, ThreadAt};
use lithium_client::models::Catalog;
use lithium_client::new_thread::NewThread;
use lithium_client::response::Response;
use lithium_client::response::agent::AgentResponse;
use lithium_client::revision::Revision;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::sync::Arc;

/// The cursor's mark and the mark of what is chosen.
const MARKS: usize = 4;

/// The row typed in, and the blank row apart from it.
const TYPING: usize = 2;

pub struct Chooser {
    pub view: View,
    title: Text,
    /// Shows while the chooser searches: the row typed in, which then has the keyboard, and a blank row under it.
    typing: View,
    input: Input,
    rows: View,
    keys: Text,
    pub named: KeysLine,
    choosing: chooser::Chooser,
    models: Catalog,
    /// Where the catalog stood as the chooser last drew.
    drawn: Revision,
    window: Window<usize>,
    room: Room,
    /// The tickets that a project's defaults set come back under.
    setting: Vec<Ticket>,
    saving: Option<(Ticket, RuntimeMode)>,
    save_error: Option<String>,
}

impl Chooser {
    pub fn in_project(&self) -> bool {
        self.choosing.defaults().is_some()
    }

    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks, models: Catalog) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let input = Input::new(app).placeholder(chooser::ASKS).grow(1.0);
        let typed = View::new(app).row().padding_x(1).child(&input);
        let typing = View::new(app).column().child(&typed).child(&View::new(app).height(1)).visible(false);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let body = View::new(app).column().child(&typing).child(&rows);
        let view = dialog::content(app, &title, None, &body, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self {
            view,
            title,
            typing,
            input,
            rows,
            keys,
            named,
            choosing: chooser::Chooser::default(),
            models,
            drawn: Revision::default(),
            window,
            room: room.clone(),
            setting: Vec::new(),
            saving: None,
            save_error: None,
        }
    }

    pub fn prepare_defaults(&mut self, project: ProjectAt, choosing: Subject, offered: Option<&DaemonOffer>) {
        self.choosing.show(&self.models, project.machine, Some(project), choosing, offered);
    }

    fn shown(&mut self, app: &App) {
        self.drawn = self.models.revision();
        self.window.to_first();
        self.view.visible(true);
        self.input.set_value("");
        self.input.placeholder(self.choosing.asks());
        self.typing.visible(self.choosing.searches());
        if self.choosing.searches() {
            self.input.focus();
        }
        self.draw(app);
    }

    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.input.on_change(move |cx, _| typed(cx));
    }

    pub fn typed(&mut self) {
        self.choosing.typed(&self.models, &self.input.value());
        self.window.to_first();
    }

    pub fn agents(&self) -> &[String] {
        self.choosing.agents()
    }

    pub fn key(&mut self, app: &App, key: &KeyEvent) -> Option<Taken> {
        let by: isize = match () {
            () if key.matches("up") => -1,
            () if key.matches("down") => 1,
            () if key.matches("enter") => {
                let chose = self.choosing.choose(&self.models);
                if matches!(chose, Some(Taken::Picked { .. })) {
                    self.window.to_first();
                    // The row it searched by goes, and the keyboard with it.
                    self.typing.visible(false);
                    app.blur();
                }
                self.draw(app);
                return chose;
            }
            () => return None,
        };
        self.choosing.step(&self.models, by);
        self.draw(app);
        None
    }

    pub fn draw(&mut self, app: &App) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
        self.input.in_theme(&theme);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let models = &self.models;
        self.title.set_text(cut_end(app, &one_line(app, &self.choosing.title(models)), inside));
        if self.saving.is_some() {
            self.keys.set_text("Saving permissions…");
        } else {
            self.keys.set_text(self.named.row(app, self.choosing.hints(models), usize::from(width)));
        }
        let said = |said: &str| wrapped(app, &shown_reason(app, said), inside).into_iter().map(ChooserLine::Said);
        let lines: Vec<ChooserLine> = self
            .choosing
            .rows(models)
            .into_iter()
            .chain(self.save_error.clone().map(Row::Said))
            .flat_map(|row| -> Vec<ChooserLine> {
                match row {
                    Row::Heading(heading) => vec![ChooserLine::Heading(one_line(app, &heading))],
                    Row::Agent(name) => vec![ChooserLine::Heading(format!("  {}", one_line(app, &name)))],
                    Row::Said(text) => said(&text).collect(),
                    Row::Choice(choice) => {
                        let (name, description) = self.choosing.named(models, &choice);
                        let (name, description) = (one_line(app, &name), one_line(app, &description));
                        let chosen = self.choosing.chosen(models, &choice);
                        let on_cursor = self.choosing.on_cursor(&choice);
                        vec![ChooserLine::Choice { name, description, chosen, on_cursor }]
                    }
                }
            })
            .collect();
        let typing = if self.choosing.searches() { TYPING } else { 0 };
        let room = usize::from(height).saturating_sub(1 + typing + self.named.rows());
        draw_choices(app, &self.rows, &lines, &self.window, room, inside, &theme);
    }
}

/// The chooser reads the page as the terminal's model has it.
impl Facts for feature::Model<'_> {
    fn on(&self) -> Machine {
        feature::Model::on(self)
    }

    fn shown(&self) -> Option<ThreadAt> {
        feature::Model::shown(self)
    }

    fn reachable(&self) -> bool {
        feature::Model::reachable(self)
    }

    fn starting(&self) -> bool {
        self.unsent().starting()
    }

    fn agent(&self) -> Option<String> {
        feature::Model::agent(self)
    }

    fn selection(&self) -> Option<Selection> {
        feature::Model::selection(self)
    }

    fn offered(&self, machine: Machine) -> Option<DaemonOffer> {
        feature::Model::offered(self, machine)
    }

    fn project(&self) -> Option<ProjectId> {
        feature::Model::project_shown(self)
    }

    fn new_thread(&self) -> Arc<NewThread> {
        self.unsent().new_thread()
    }

    fn thread_shown(&self) -> Option<Arc<Thread>> {
        feature::Model::thread_shown(self)
    }

    fn run_on(&self) -> Vec<FolderAt> {
        feature::Model::run_on(self)
    }

    fn addable(&self) -> Option<ProjectAt> {
        feature::Model::addable(self)
    }

    fn offers_copy(&self) -> bool {
        feature::Model::offers_copy(self)
    }

    fn offers_worktree(&self) -> bool {
        feature::Model::offers_worktree(self)
    }

    fn avoided(&self) -> Vec<Machine> {
        feature::Model::avoided(self)
    }

    fn head(&self, at: &FolderAt) -> Option<GitStanding> {
        self.checkout_head(at)
    }

    fn machine_name(&self, machine: Machine) -> String {
        feature::Model::machine_name(self, machine)
    }

    fn branches(&self, folder: &str) -> Option<BranchList> {
        feature::Model::branches(self, folder)
    }

    fn switching(&self, folder: &str) -> Option<String> {
        feature::Model::switching(self, folder)
    }

    fn new_base(&self) -> Option<String> {
        feature::Model::new_base(self)
    }
}

impl Chooser {
    pub fn open(
        &mut self,
        app: &App,
        command: Command,
        thread: Option<ThreadAt>,
        first: bool,
        around: &mut dyn DialogSurroundings,
    ) -> DialogOutcome {
        let model = around.model();
        let model = thread.map_or(model, |id| model.for_thread(id));
        if !self.choosing.open(&model, &self.models, command, thread) {
            return DialogOutcome::Close;
        }
        if first {
            self.choosing.first_permissions(&model.machine_name(model.on()));
        }
        if self.choosing.runs_on() {
            for at in around.model().run_on() {
                around.daemons().ask_head(at.machine, at.folder);
            }
        }
        self.shown(app);
        let on = self.choosing.on();
        for agent in self.choosing.agents().to_vec() {
            let _ = around.daemons().refresh_models(on, agent);
        }
        DialogOutcome::Took
    }
}

impl Dialog for Chooser {
    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in the chooser", self.named.all())
    }

    fn opened_by(&self) -> Option<Command> {
        Some(self.choosing.opened_by())
    }

    fn about_the_thread(&self) -> bool {
        true
    }

    fn shown(&mut self, app: &App, _: &mut dyn DialogSurroundings) {
        if self.in_project() {
            self.shown(app);
        }
    }

    fn hidden(&mut self, _: &App, _: &mut dyn DialogSurroundings) {
        self.choosing = chooser::Chooser::default();
        self.saving = None;
        self.save_error = None;
    }

    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        if self.saving.is_some() {
            return DialogOutcome::Took;
        }
        if key.matches("escape") || back {
            return match self.choosing.defaults() {
                Some(_) => DialogOutcome::Settings(None),
                None => DialogOutcome::Close,
            };
        }
        if key.matches(chooser::STAR) {
            if let Some((on, agent, id)) = self.choosing.starring() {
                around.daemons().toggle_favorite(on, &agent, &id);
            }
            return DialogOutcome::Took;
        }
        // Any other key is typed into its search.
        if self.choosing.searches() && !["up", "down", "enter"].into_iter().any(|named| key.matches(named)) {
            return DialogOutcome::Passed;
        }
        match Chooser::key(self, app, key) {
            Some(Taken::Took { agent, selection, part }) => {
                if self.choosing.is_first_permissions() {
                    let on = self.choosing.on();
                    if around.model().on() != on || around.model().shown().is_some() {
                        return DialogOutcome::Close;
                    }
                    let Ok(ticket) = around.daemons().set_default_mode(on, selection.mode) else {
                        self.save_error = Some(DROPPED.to_owned());
                        self.draw(app);
                        return DialogOutcome::Took;
                    };
                    self.save_error = None;
                    self.saving = Some((ticket, selection.mode));
                    self.draw(app);
                    around.hear(ticket);
                    return DialogOutcome::Took;
                }
                around.daemons().apply_choice(self.choosing.thread(), agent, selection, part);
                around.close();
            }
            Some(Taken::Picked { agent, selection }) => {
                around.daemons().apply_choice(self.choosing.thread(), agent, selection, chooser::Part::Model);
            }
            Some(Taken::Machine(machine)) => {
                around.close();
                let run_on = around.model().run_on();
                if let Some(FolderAt { machine, folder }) = run_on.into_iter().find(|at| at.machine == machine) {
                    around.queue(Ask::MoveNew { machine, folder });
                }
            }
            Some(Taken::Add(project)) => {
                around.queue(Ask::OpenDialog(DialogOpen::AddProject(project)));
            }
            Some(Taken::Worktree(placement)) => {
                around.close();
                let model = around.model();
                if chooser::can_place(&model, placement) {
                    place(around, placement);
                }
            }
            Some(Taken::Defaults(project, defaults)) => {
                if let Ok(ticket) = around.daemons().set_project_defaults(project, defaults) {
                    around.hear(ticket);
                    self.setting.push(ticket);
                }
            }
            None => {}
        }
        DialogOutcome::Took
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        let choice = self.window.pointed(row).and_then(|at| self.choosing.choices(&self.models).into_iter().nth(at))?;
        self.choosing.point(choice);
        Some(PointerAction::enter())
    }

    fn draw(&mut self, app: &App, _: &dyn DialogSurroundings) {
        Chooser::draw(self, app);
    }
}

impl Feature for Chooser {
    fn available(&self, _: &App, command: Command, model: &feature::Model) -> bool {
        chooser::available(model, command)
    }

    fn why_not(&self, _: &App, command: Command, model: &feature::Model) -> Option<&'static str> {
        crate::slash::name(command).and_then(|_| crate::slash::reason(command, model))
    }

    fn title(&self, _: &App, command: Command, model: &feature::Model) -> &'static str {
        chooser::title(model, command)
    }

    fn run(&mut self, _: &App, command: Command, cx: &mut dyn Context) {
        match command {
            Command::Model if cx.model().needs_provider() => cx.queue(Ask::Providers(cx.model().on())),
            Command::Worktree => place(cx, chooser::toggle_worktree(&cx.model())),
            Command::Host | Command::Model | Command::Effort | Command::Mode | Command::Workflow => {
                cx.queue(Ask::OpenDialog(DialogOpen::Chooser(command, cx.model().shown())));
            }
            _ => {}
        }
    }

    /// Drawn again as the agents' models are listed, while it has the keys.
    fn refresh(&mut self, app: &App, cx: &mut dyn Context) -> bool {
        if self.choosing.runs_on() {
            if !cx.model().has_keys() || !self.choosing.checkouts_moved(chooser::checkouts(&cx.model())) {
                return false;
            }
            self.draw(app);
            return true;
        }
        let catalog = self.models.revision();
        if catalog == self.drawn || !cx.model().has_keys() {
            return false;
        }
        self.drawn = catalog;
        self.choosing.listed(&self.models);
        self.draw(app);
        true
    }

    fn heard(&mut self, app: &App, ticket: Ticket, _: Machine, answer: Answer, cx: &mut dyn Context) {
        if let Some((asked, mode)) = self.saving
            && asked == ticket
        {
            self.saving = None;
            if matches!(answer, Answer::Response(Response::Agent(AgentResponse::DefaultModeSet)))
                && cx.model().on() == self.choosing.on()
                && cx.model().shown().is_none()
            {
                cx.daemons().choose_new_mode(mode);
                cx.queue(Ask::PermissionsSet);
                cx.close();
            } else if let Answer::Response(Response::Refused(reason)) = answer {
                self.save_error = Some(reason);
                self.draw(app);
            } else {
                cx.queue(Ask::Note(DROPPED.to_owned()));
                cx.close();
            }
            return;
        }
        let Some(at) = self.setting.iter().position(|asked| *asked == ticket) else { return };
        self.setting.remove(at);
        let reason = match answer {
            Answer::Response(Response::Refused(reason)) => reason,
            Answer::Dropped => DROPPED.to_owned(),
            _ => return,
        };
        cx.queue(Ask::Say(SaidIn::List, format!("Cannot set its defaults: {}", shown_reason(app, &reason))));
    }
}

fn place(cx: &mut (impl Context + ?Sized), placement: chooser::Placement) {
    cx.daemons().choose_placement(placement);
    cx.queue(Ask::ShowWorktree(placement == chooser::Placement::Worktree));
}

#[derive(Clone)]
pub(crate) enum ChooserLine {
    Heading(String),
    Said(String),
    Choice { name: String, description: String, chosen: bool, on_cursor: bool },
}

/// `window` has each choice by its number among the choices.
pub(crate) fn draw_choices(
    app: &App,
    rows: &View,
    lines: &[ChooserLine],
    window: &Window<usize>,
    room: usize,
    inside: usize,
    theme: &Theme,
) {
    let apart = |(at, line): (usize, &ChooserLine)| {
        let heading = at > 0 && matches!(line, ChooserLine::Heading(_));
        heading.then(|| ChooserLine::Said(String::new())).into_iter().chain([line.clone()])
    };
    let lines: Vec<ChooserLine> = lines.iter().enumerate().flat_map(apart).collect();
    let choice = |line: &ChooserLine| matches!(line, ChooserLine::Choice { .. });
    let mark = lines.iter().position(|line| matches!(line, ChooserLine::Choice { on_cursor: true, .. })).map(|at| {
        // What is said directly above the choice, its section's headings among it, comes into view with it.
        let said = lines[..at].iter().rev().take_while(|line| !choice(line)).count();
        (lines[..at].iter().filter(|line| choice(line)).count(), at - said..at + 1)
    });
    let shown = window.show(lines.len(), room, mark);
    let widest = lines.iter().filter_map(|line| match line {
        ChooserLine::Choice { name, .. } => Some(columns(app, name)),
        _ => None,
    });
    let widest = widest.max().unwrap_or(0).min(inside.saturating_sub(MARKS));
    let mut number = lines[..shown.start].iter().filter(|line| choice(line)).count();
    rows.clear();
    for line in &lines[shown] {
        let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
        match line {
            ChooserLine::Heading(heading) => {
                view.add(&Text::new(app, heading.as_str()).bold().wrap(WrapMode::None));
            }
            ChooserLine::Said(said) => {
                view.add(&Text::new(app, said.as_str()).fg(theme.muted).wrap(WrapMode::None));
            }
            ChooserLine::Choice { name, description, chosen, on_cursor } => {
                if *on_cursor {
                    view.bg(theme.highlight_bg);
                }
                let marks = format!("{}{}", if *on_cursor { "› " } else { "  " }, if *chosen { "● " } else { "  " });
                let beside = inside.saturating_sub(MARKS + widest + 2);
                let name = Text::new(app, cut_end(app, name, widest)).width(widest as u16).wrap(WrapMode::None);
                view.add(&Text::new(app, marks).shrink(0.0).wrap(WrapMode::None)).add(&name);
                if !description.is_empty() && beside > 0 {
                    let description = format!("  {}", cut_end(app, description, beside));
                    view.add(&Text::new(app, description).fg(theme.muted).wrap(WrapMode::None));
                }
                window.row(&view, number);
                number += 1;
            }
        }
        rows.add(&view);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::StartPage;
    use crate::testing::WholeList;
    use crate::testing::*;
    use lithium_client::chooser::mode_name;
    use lithium_client::data::{
        DefaultModel, Defaults, Model, ModelList, ModelOption, OptionValue, RememberedChoice, RuntimeMode,
    };
    use lithium_protocol::request;
    use lithium_protocol::{
        Account, ClientMessage, ItemId, Limits, Options, Project, Setting, Settings, Thread, ThreadEvent,
        WorkspaceUpdate,
    };
    use opentui::testing::TestApp;
    use std::collections::BTreeMap;

    fn model(id: &str) -> Model {
        Model { id: id.to_owned(), name: id.to_owned(), description: "The same reply.".to_owned(), project: None }
    }

    /// The footer is the row over the message box's last, and a new thread's strip is the first row under the box that
    /// is not empty.
    fn runs_on(frame: &str) -> String {
        let rows: Vec<&str> = frame.lines().collect();
        let Some(last) = rows.iter().rposition(|row| row.contains('┃')) else { return String::new() };
        let footer = last.checked_sub(1).map_or("", |footer| rows[footer]);
        let strip = rows[last + 1..].iter().find(|row| !row.trim().is_empty()).copied().unwrap_or_default();
        format!("{} {}", footer.replace('┃', "").trim(), strip.trim())
    }

    fn reasoning(effort: &str, default: bool) -> OptionValue {
        OptionValue { id: effort.to_lowercase(), label: effort.to_owned(), description: String::new(), default }
    }

    fn listed(default: Option<&str>) -> ModelList {
        let values = vec![reasoning("Default", true), reasoning("High", false)];
        let effort = ModelOption { id: "effort".to_owned(), label: "Reasoning".to_owned(), values };
        let options = BTreeMap::from([("first".to_owned(), vec![effort])]);
        let default = default.map(str::to_owned);
        ModelList::Listed { models: vec![model("first"), model("second")], options, default, resolved: BTreeMap::new() }
    }

    fn choose_model(app: &TestApp, named: &str) {
        crate::testing::shortcut(app, "a m");
        app.proxy().send(models_offered("test", listed(None))).unwrap();
        choose_shown(app, named);
    }

    fn choose_mode(app: &TestApp, mode: RuntimeMode) {
        crate::testing::shortcut(app, "a p");
        choose_shown(app, mode_name(mode));
    }

    fn choose_shown(app: &TestApp, named: &str) {
        let on = |app: &TestApp| settled(app).lines().any(|line| line.contains("› ") && line.contains(named));
        for key in ["up", "down"] {
            for _ in 0..32 {
                if on(app) {
                    app.press("enter");
                    return;
                }
                app.press(key);
            }
        }
        panic!("no line has {named}");
    }

    fn list(agents: &[&str], folder: &str, defaults: Defaults) -> WholeList {
        let agents: Vec<String> = agents.iter().map(|agent| (*agent).to_owned()).collect();
        let account = |agent: &String| Account {
            id: agent.clone(),
            provider: agent.clone(),
            enabled: true,
            isolated: false,
            preferences: Vec::new(),
            missing_programs: Vec::new(),
            name: agent.clone(),
            arguments: None,
            through: None,
            limits: Limits::NoSource { pool: None },
            pooled: None,
        };
        let projects = vec![Project { defaults, ..project(folder) }];
        let (remembered, threads) = (BTreeMap::new(), Vec::new());
        WholeList {
            agents: agents.clone(),
            choosing: agents.clone(),
            accounts: agents.iter().map(account).collect(),
            remembered,
            projects,
            threads,
        }
    }

    fn started(sent: &[ClientMessage]) -> (Vec<Option<String>>, Vec<Option<Selection>>) {
        let agents = sent.iter().filter_map(|sent| match sent {
            ClientMessage::Start(request::Start { agent, .. }) => Some(agent.clone()),
            _ => None,
        });
        (agents.collect(), carried(sent))
    }

    fn start_on(app: &TestApp, text: &str, agent: &str) {
        app.type_text(text);
        app.press("enter");
        let thread = Thread { selection: Some(Selection::default()), ..Thread::new(THREAD, agent, PROJECT) };
        app.proxy().send(thread_given(thread)).unwrap();
        settled(app);
    }

    fn carried(sent: &[ClientMessage]) -> Vec<Option<Selection>> {
        let carried = |sent: &ClientMessage| match sent {
            ClientMessage::Send(request::Send { selection, .. }) => Some(selection.clone()),
            _ => None,
        };
        sent.iter().filter_map(carried).collect()
    }

    #[test]
    fn once_the_daemon_takes_a_choice_the_row_and_the_next_message_follow_what_it_holds() {
        let full = Selection::default();
        let (app, sent) = showing(80, 20, Thread { selection: Some(full.clone()), ..earlier() });
        let supervised = Selection { mode: RuntimeMode::ApprovalRequired, ..Selection::default() };
        choose_mode(&app, supervised.mode);
        app.type_text("First");
        app.press("enter");
        settled(&app);
        let Some(ClientMessage::Send(request::Send { send_id, .. })) = sent.borrow().last().cloned() else {
            panic!("not sent")
        };
        let (item, selection) = (ItemId(2), Some(supervised.clone()));
        for taken in [
            ThreadEvent::MessageWaiting {
                agent: None,
                item,
                text: "First".to_owned(),
                send_id: Some(send_id),
                selection,
                attachments: Vec::new(),
                held: false,
                unattended: false,
                scheduled_task: None,
            },
            ThreadEvent::TurnStarted { message: item, at: None },
            ThreadEvent::Selected { selection: supervised.clone() },
            // Another interface's message, handed over since.
            ThreadEvent::Selected { selection: full.clone() },
        ] {
            app.proxy().send(event(taken)).unwrap();
        }
        let row = runs_on(&settled(&app));
        app.type_text("Second");
        app.press("enter");
        settled(&app);

        assert!(row.contains(mode_name(full.mode)), "{row}");
        let ran_on = carried(&sent.borrow()).pop().unwrap().unwrap_or(full);
        assert!(row.contains(mode_name(ran_on.mode)), "the row says {row:?} and the message ran on {ran_on:?}");
    }

    #[test]
    fn a_choice_made_before_a_new_threads_first_message_shows_in_the_row_and_goes_with_it() {
        let (app, sent) = starting(80, 20, StartPage::New { agent: None, folder: "/home/someone".to_owned() });
        let agents = vec!["test".to_owned()];
        app.proxy()
            .send(WholeList {
                projects: Vec::new(),
                remembered: Default::default(),
                agents: agents.clone(),
                choosing: agents,
                accounts: Vec::new(),
                threads: Vec::new(),
            })
            .unwrap();
        settled(&app);

        choose_mode(&app, RuntimeMode::ApprovalRequired);
        let row = runs_on(&settled(&app));
        app.type_text("Ask first");
        app.press("enter");
        let thread = Thread { selection: Some(Selection::default()), ..Thread::new(THREAD, "test", "/home/someone") };
        app.proxy().send(thread_given(thread)).unwrap();
        settled(&app);

        assert!(row.contains(mode_name(RuntimeMode::ApprovalRequired)), "{row}");
        let supervised = Selection { mode: RuntimeMode::ApprovalRequired, ..Selection::default() };
        assert_eq!(carried(&sent.borrow()), [Some(supervised)]);
    }

    #[test]
    fn a_new_thread_starts_on_what_is_remembered_and_its_first_message_carries_the_options_chosen() {
        let (app, sent) = starting(100, 20, StartPage::New { agent: None, folder: "/home/someone".to_owned() });
        let (agents, threads) = (vec!["test".to_owned()], Vec::new());
        let remembered = RememberedChoice { model: Some("first".to_owned()), options: BTreeMap::new() };
        let remembered = BTreeMap::from([("test".to_owned(), remembered)]);
        app.proxy()
            .send(WholeList {
                agents: agents.clone(),
                choosing: agents,
                accounts: Vec::new(),
                remembered,
                projects: Vec::new(),
                threads,
            })
            .unwrap();
        let before = runs_on(&settled(&app));

        app.type_text("/effort");
        app.press("enter");
        app.proxy().send(models_offered("test", listed(None))).unwrap();
        choose_shown(&app, "High");
        let row = runs_on(&settled(&app));
        app.type_text("Think hard");
        app.press("enter");
        let thread = Thread { selection: Some(Selection::default()), ..Thread::new(THREAD, "test", "/home/someone") };
        app.proxy().send(thread_given(thread)).unwrap();
        settled(&app);

        assert!(before.contains("first") && before.contains(mode_name(RuntimeMode::FullAccess)), "{before}");
        assert!(row.contains("first · High"), "{row}");
        let options = Options::from([("effort".to_owned(), reasoning("High", false))]);
        let chosen = Selection { model: Some("first".to_owned()), options, ..Selection::default() };
        assert_eq!(carried(&sent.borrow()), [Some(chosen)]);
    }

    /// The chooser stays open on the reasoning of a model chosen for the thread shown, and the page's strip under it
    /// shows the model at once.
    #[test]
    fn a_model_chosen_for_the_thread_shown_shows_on_the_page_while_the_chooser_stays_open() {
        let (app, _) = showing(100, 24, Thread { selection: Some(Selection::default()), ..earlier() });
        app.proxy().send(list(&["test"], PROJECT, Defaults::default())).unwrap();
        settled(&app);

        choose_model(&app, "first");
        let frame = settled(&app);

        assert!(frame.contains("Reasoning"), "{frame}");
        assert!(runs_on(&frame).contains("first · Default"), "{frame}");
    }

    #[test]
    fn the_side_chats_model_and_permissions_go_only_with_its_own_message() {
        use lithium_protocol::{ForkedFrom, ThreadId};

        let parent = Thread { selection: Some(Selection::default()), ..earlier() };
        let (app, sent) = showing(100, 30, parent);
        app.proxy().send(list(&["test"], PROJECT, Defaults::default())).unwrap();
        settled(&app);
        choose_mode(&app, RuntimeMode::ApprovalRequired);
        crate::testing::shortcut(&app, "c n");
        let side = ThreadId(2);
        let from = ForkedFrom { thread: THREAD, turn: Some(ItemId(0)), title: "Aside".to_owned(), side_chat: true };
        let chat = Thread {
            forked_from: Some(from),
            selection: Some(Selection::default()),
            ..Thread::new(side, "test", PROJECT)
        };
        app.proxy().send(thread_given(chat)).unwrap();
        settled(&app);

        app.type_text("/permissions");
        app.press("enter");
        choose_shown(&app, mode_name(RuntimeMode::AutoAcceptEdits));
        choose_model(&app, "first");
        choose_shown(&app, "High");
        app.type_text("An aside");
        app.press("enter");
        crate::testing::shortcut(&app, "w j");
        app.type_text("Continue");
        app.press("enter");

        let sent = sent.borrow();
        let choice = |thread| {
            sent.iter().find_map(|message| {
                let ClientMessage::Send(send) = message else { return None };
                let selection = send.selection.as_ref()?;
                let effort = selection.options.get("effort").map(|effort| effort.id.as_str());
                (send.thread == thread).then_some((selection.mode, selection.model.as_deref(), effort))
            })
        };
        assert_eq!(choice(side), Some((RuntimeMode::AutoAcceptEdits, Some("first"), Some("high"))));
        assert_eq!(choice(THREAD), Some((RuntimeMode::ApprovalRequired, None, None)));
    }

    #[test]
    fn a_started_thread_offers_every_agent_and_its_next_message_names_the_one_chosen() {
        let (app, sent) = showing(100, 30, Thread { selection: Some(Selection::default()), ..earlier() });
        app.proxy().send(list(&["test", "other"], PROJECT, Defaults::default())).unwrap();
        settled(&app);

        crate::testing::shortcut(&app, "a m");
        let (options, resolved) = (BTreeMap::new(), BTreeMap::new());
        let third = ModelList::Listed { models: vec![model("third")], options, default: None, resolved };
        for (agent, models) in [("test", listed(Some("first"))), ("other", third)] {
            app.proxy().send(models_offered(agent, models)).unwrap();
        }
        choose_shown(&app, "third");
        let sends = |text: &str| {
            app.type_text(text);
            app.press("enter");
            settled(&app);
            let sent = sent.borrow();
            let sent = sent.iter().rev().find_map(|sent| match sent {
                ClientMessage::Send(send) => Some(send.clone()),
                _ => None,
            });
            sent.expect("a message is sent")
        };
        let first = sends("Go on");
        let on = |sent: &request::Send| {
            let model = sent.selection.as_ref().and_then(|selection| selection.model.clone());
            (sent.agent.clone(), model)
        };
        let chosen = (Some("other".to_owned()), Some("third".to_owned()));
        assert_eq!(on(&first), chosen);

        // Taken by the daemon, and held there by an interrupt, it is passed by the next message, which has to say so too.
        let request::Send { text, send_id, agent, selection, .. } = first;
        let (item, send_id, held, unattended) = (ItemId(90), Some(send_id), true, false);
        let waits = ThreadEvent::MessageWaiting {
            item,
            text,
            send_id,
            agent,
            selection,
            attachments: Vec::new(),
            held,
            unattended,
            scheduled_task: None,
        };
        app.proxy().send(event(waits)).unwrap();
        settled(&app);
        assert_eq!(on(&sends("And then this")), chosen);
    }

    /// The cursor opens on the model in use, which what is typed may no longer list.
    #[test]
    fn enter_takes_the_first_model_that_what_is_typed_finds() {
        let (app, sent) = showing(100, 30, Thread { selection: Some(Selection::default()), ..earlier() });
        app.proxy().send(list(&["test", "other"], PROJECT, Defaults::default())).unwrap();
        settled(&app);

        crate::testing::shortcut(&app, "a m");
        let (options, resolved) = (BTreeMap::new(), BTreeMap::new());
        let third = ModelList::Listed { models: vec![model("third")], options, default: None, resolved };
        for (agent, models) in [("test", listed(Some("first"))), ("other", third)] {
            app.proxy().send(models_offered(agent, models)).unwrap();
        }
        settled(&app);
        app.type_text("thi");
        let found = settled(&app);
        app.press("enter");
        app.type_text("Go on");
        app.press("enter");
        settled(&app);

        assert!(found.contains("third") && !found.contains("second"), "{found}");
        let ran_on = sent.borrow().iter().find_map(|sent| match sent {
            ClientMessage::Send(send) => Some((send.agent.clone(), send.selection.clone()?.model)),
            _ => None,
        });
        assert_eq!(ran_on, Some((Some("other".to_owned()), Some("third".to_owned()))));
    }

    #[test]
    fn a_new_thread_starts_on_its_projects_own_default_model_and_mode() {
        let (app, sent) = starting(100, 20, StartPage::New { agent: None, folder: PROJECT.to_owned() });
        let own = DefaultModel { agent: "other".to_owned(), model: "third".to_owned(), options: Options::new() };
        let defaults = Defaults { model: Some(own), mode: Some(RuntimeMode::ApprovalRequired) };
        app.proxy().send(list(&["test", "other"], PROJECT, defaults)).unwrap();
        let last = Some("test".to_owned());
        app.proxy().send(WorkspaceUpdate::NewThreads { mode: RuntimeMode::Auto, agent: last }).unwrap();
        settled(&app);

        start_on(&app, "Go", "other");

        let supervised =
            Selection { model: Some("third".to_owned()), mode: RuntimeMode::ApprovalRequired, ..Selection::default() };
        assert_eq!(started(&sent.borrow()), (vec![Some("other".to_owned())], vec![Some(supervised)]));
    }

    #[test]
    fn a_new_thread_offers_every_agent_and_starts_on_the_one_chosen_or_else_the_one_last_used() {
        let mut runs = Vec::new();
        for chooses in [false, true] {
            let (app, sent) = starting(100, 30, StartPage::New { agent: None, folder: PROJECT.to_owned() });
            app.proxy().send(list(&["test", "other"], PROJECT, Defaults::default())).unwrap();
            let last = Some("other".to_owned());
            app.proxy().send(WorkspaceUpdate::NewThreads { mode: RuntimeMode::Auto, agent: last }).unwrap();
            settled(&app);
            if chooses {
                crate::testing::shortcut(&app, "a m");
                let (options, resolved) = (BTreeMap::new(), BTreeMap::new());
                let third = ModelList::Listed { models: vec![model("third")], options, default: None, resolved };
                for (agent, models) in [("test", listed(None)), ("other", third)] {
                    app.proxy().send(models_offered(agent, models)).unwrap();
                }
                let frame = settled(&app);
                assert!(frame.contains("  test") && frame.contains("  other"), "{frame}");
                choose_shown(&app, "second");
            }
            start_on(&app, "Go", if chooses { "test" } else { "other" });
            runs.push(started(&sent.borrow()));
        }

        let auto = |model: Option<&str>| {
            Some(Selection { model: model.map(str::to_owned), mode: RuntimeMode::Auto, ..Selection::default() })
        };
        assert_eq!(runs[0], (vec![Some("other".to_owned())], vec![auto(None)]));
        assert_eq!(runs[1], (vec![Some("test".to_owned())], vec![auto(Some("second"))]));
    }

    #[test]
    fn a_thread_whose_agent_takes_no_choice_shows_what_its_program_says_and_no_chooser() {
        let settings = Settings {
            model: Setting::new("gpt-5"),
            mode: Setting::new("on request"),
            runtime_mode: None,
            plan: false,
        };
        let (app, sent) = showing(80, 20, Thread { settings, ..earlier() });

        crate::testing::shortcut(&app, "a m");
        crate::testing::shortcut(&app, "a p");
        let frame = settled(&app);

        assert!(runs_on(&frame).contains("gpt-5"), "{frame}");
        assert!(!frame.contains("Full access"), "{frame}");
        assert!(sent.borrow().is_empty(), "{:?}", sent.borrow());
    }
}
