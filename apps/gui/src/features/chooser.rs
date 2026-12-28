//! The chooser: one dialog shown as several kinds, choosing the model and provider, the reasoning effort, the
//! permission mode, and the machine and workspace of a new thread, for the thread the page shows or its new thread.
//! What it lists and what a choice takes are the client library's, in [`lithium_client::chooser`]; this holds the
//! field typed in where it searches, draws its rows, takes its keys and clicks, and carries out what was taken.

use crate::choices::{self, Line};
use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, Heard, KeyState, Opening, Place, SaidIn, View, Word};
use crate::keys::{self, Command, DialogKind, Hint, Owner};
use crate::listing::Listed;
use crate::look::{CHOICE, Look, one_line};
use crate::parts::Icon;
use crate::preferences;
use crate::shown::Showing;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, Keystroke,
    ListAlignment, ListState, ParentElement, Render, Styled, Subscription, Window, div,
};
use gpui_component::input::{InputEvent, InputState};
use lithium_client::chooser::{self, Facts, Models, Part, Row, Subject, Taken};
use lithium_client::client::{Notice, Outcome, Part as Moved, Snapshot, Ticket};
use lithium_client::daemons::DaemonOffer;
use lithium_client::data::{BranchList, GitStanding, RuntimeMode, Selection, Thread};
use lithium_client::link::DROPPED;
use lithium_client::listing;
use lithium_client::machine::{FolderAt, Machine, ProjectAt, ThreadAt};
use lithium_client::new_thread::NewThread;
use lithium_client::response::Response;
use lithium_client::response::agent::AgentResponse;
use lithium_client::revision::Revision;
use std::rc::Rc;
use std::sync::Arc;

pub struct Chooser {
    focus: FocusHandle,
    /// Typed in where it searches, and has the keyboard then.
    input: Entity<InputState>,
    choosing: chooser::Chooser,
    /// Where the models stood as it last placed its cursor.
    drawn: Revision,
    list: ListState,
    /// Discriminants and wrapping lengths of rows last synced into `list`, skipping resets on cursor moves.
    list_shape: Vec<(u8, usize)>,
    /// Whether the row under the cursor is to scroll into view when next drawn, as after a key moved it.
    follow: bool,
    /// The tickets that a project's defaults set come back under.
    setting: Vec<Ticket>,
    /// A first permission choice takes effect only once the selected machine accepts it.
    saving: Option<(Ticket, RuntimeMode)>,
    refusal: Option<String>,
    /// The project whose defaults it chooses, opened from Settings, which it goes back to.
    defaults: Option<ProjectAt>,
    _typed: Subscription,
}

/// Whether the command chooses for the thread now, as a side chat's pane asks of its own.
pub fn chooses(thread: ThreadAt, command: Command, cx: &App) -> bool {
    chooser::can_choose(&Page::of(Some(thread), cx), command)
}

/// What the chooser reads of the page: the thread named, or else the page's thread or new thread.
pub(crate) struct Page<'a> {
    snapshot: &'a Snapshot,
    on: Machine,
    shown: Option<ThreadAt>,
}

impl<'a> Page<'a> {
    pub(crate) fn of(thread: Option<ThreadAt>, cx: &'a App) -> Self {
        let showing = Showing::global(cx);
        let shown = thread.or(showing.page().thread());
        let on = shown.map_or(showing.machine(), |at| at.machine);
        Self { snapshot: Daemons::global(cx).snapshot(), on, shown }
    }

    fn up(&self, machine: Machine) -> bool {
        self.snapshot
            .machines()
            .into_iter()
            .find(|state| state.machine == machine)
            .is_none_or(|state| state.down.is_none())
    }
}

impl Facts for Page<'_> {
    fn on(&self) -> Machine {
        self.on
    }

    fn shown(&self) -> Option<ThreadAt> {
        self.shown
    }

    fn reachable(&self) -> bool {
        self.up(self.on) && self.shown.is_none_or(|at| self.snapshot.thread(at).is_some_and(|of| of.follows()))
    }

    fn starting(&self) -> bool {
        self.snapshot.new_thread().starting
    }

    fn agent(&self) -> Option<String> {
        match self.shown {
            Some(at) => self.snapshot.thread(at)?.agent(),
            None => self.snapshot.new_thread().agent,
        }
    }

    fn selection(&self) -> Option<Selection> {
        match self.shown {
            Some(at) => self.snapshot.thread(at)?.selection(),
            None => self.snapshot.new_thread().selection,
        }
    }

    fn offered(&self, machine: Machine) -> Option<DaemonOffer> {
        self.snapshot.offer(machine)
    }

    fn new_thread(&self) -> Arc<NewThread> {
        Arc::new(self.snapshot.new_thread().choices)
    }

    fn thread_shown(&self) -> Option<Arc<Thread>> {
        Some(self.snapshot.thread(self.shown?)?.thread())
    }

    fn run_on(&self) -> Vec<FolderAt> {
        if self.shown.is_some() {
            return Vec::new();
        }
        self.snapshot.new_thread().run_on
    }

    fn addable(&self) -> Option<ProjectAt> {
        if self.shown.is_some() { None } else { self.snapshot.new_thread().addable }
    }

    fn offers_worktree(&self) -> bool {
        self.shown.is_none() && self.snapshot.new_thread().offers_worktree
    }

    fn avoided(&self) -> Vec<Machine> {
        self.snapshot.avoided()
    }

    fn head(&self, at: &FolderAt) -> Option<GitStanding> {
        self.snapshot.head(at.clone())
    }

    fn machine_name(&self, machine: Machine) -> String {
        let machines = self.snapshot.machines();
        machines.into_iter().find(|state| state.machine == machine).map(|state| state.name).unwrap_or_default()
    }

    fn branches(&self, folder: &str) -> Option<BranchList> {
        self.snapshot.branches(FolderAt { machine: self.on, folder: folder.to_owned() })
    }

    fn switching(&self, folder: &str) -> Option<String> {
        self.snapshot.switching(FolderAt { machine: self.on, folder: folder.to_owned() })
    }

    fn new_base(&self) -> Option<String> {
        self.snapshot.new_thread().base
    }
}

impl Chooser {
    fn models(cx: &App) -> &Snapshot {
        Daemons::global(cx).snapshot()
    }

    /// The new thread starts in a new worktree, or in its folder's own checkout.
    fn want_worktree(wants: bool, cx: &App) {
        if let Some(client) = Daemons::global(cx).client() {
            client.want_new_worktree(wants);
        }
    }

    /// What the cursor is on is taken, and carried out.
    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving.is_some() {
            return;
        }
        let Some(taken) = self.choosing.choose(Self::models(cx)) else { return };
        let client = Daemons::global(cx).client();
        match taken {
            Taken::Took { selection, .. } if self.choosing.is_first_permissions() => {
                if let Some(client) = client {
                    self.refusal = None;
                    let ticket = client.set_default_mode(self.choosing.on(), selection.mode);
                    self.saving = Some((ticket, selection.mode));
                }
            }
            Taken::Took { agent, selection, part } => {
                if let Some(client) = client {
                    client.apply_choice(self.choosing.thread(), agent, selection, part);
                }
                cx.emit(Ask::Close);
            }
            Taken::Picked { agent, selection } => {
                if let Some(client) = client {
                    client.apply_choice(self.choosing.thread(), agent, selection, Part::Model);
                }
                self.list.reset(0);
                self.list_shape.clear();
                self.follow = true;
                // The field it searched by is gone, and the keyboard with it.
                window.focus(&self.focus, cx);
            }
            Taken::Machine(machine) => {
                cx.emit(Ask::Close);
                let run_on = Page::of(None, cx).run_on();
                if let Some(FolderAt { machine, folder }) = run_on.into_iter().find(|at| at.machine == machine) {
                    cx.emit(Ask::MoveNew { machine, folder });
                }
            }
            Taken::Add(project) => cx.emit(Ask::PutUp(Opening::AddProject(project))),
            Taken::Worktree(worktree) => {
                cx.emit(Ask::Close);
                let page = Page::of(None, cx);
                if chooser::wants_worktree(&page) != worktree && chooser::available(&page, Command::Worktree) {
                    Self::want_worktree(worktree, cx);
                }
            }
            Taken::Defaults(project, defaults) => {
                if let Some(client) = client {
                    self.setting.push(client.set_project_defaults(project, defaults));
                }
            }
        }
        cx.notify();
    }
}

impl Chooser {
    /// Opened on the model and mode new threads of the project start on, as the terminal's Settings opens it: the
    /// agents its machine offers, and the mode every project starts in where it names none.
    fn open_defaults(&mut self, project: ProjectAt, cx: &mut Context<Self>) {
        let read = Listed::of(cx);
        let snapshot = read.snapshot();
        let Some(kept) = read.list().projects.get(&project) else { return cx.emit(Ask::Close) };
        let roster = snapshot.roster();
        let named = |machine| one_line(&roster.name(machine));
        let (title, on) = listing::project_named(read.list(), read.key_of(), project, named).unwrap_or_default();
        let offered = snapshot.offer(project.machine);
        let own = kept.defaults.model.as_ref().map(|model| model.agent.as_str());
        let (agents, mode) = match &offered {
            Some(offered) => (offered.offered_to_choose(own), offered.default_mode),
            None => Default::default(),
        };
        let subject = Subject::Defaults {
            title: format!("{}{on}", one_line(&title)),
            agents,
            defaults: kept.defaults.clone(),
            mode,
        };
        self.choosing.show(snapshot, project.machine, Some(project), subject, offered.as_ref());
        self.defaults = Some(project);
        self.drawn = snapshot.revision();
        self.list.reset(0);
        self.list_shape.clear();
        self.follow = true;
        if let Some(client) = Daemons::global(cx).client() {
            for agent in self.choosing.agents() {
                client.refresh_models(project.machine, agent.clone());
            }
        }
        cx.notify();
    }
}

impl EventEmitter<Ask> for Chooser {}

impl View for Chooser {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Chooser)];

    fn available(&self, command: Command, cx: &App) -> bool {
        chooser::available(&Page::of(None, cx), command)
    }

    fn title(&self, command: Command, cx: &App) -> &'static str {
        chooser::title(&Page::of(None, cx), command)
    }

    fn run(&mut self, command: Command, _window: &mut Window, cx: &mut Context<Self>) {
        let page = Page::of(None, cx);
        match command {
            Command::Model if chooser::needs_provider(&page) => {
                cx.emit(Ask::PutUp(Opening::Welcome { on: page.on(), first: false }));
            }
            Command::Worktree => Self::want_worktree(!chooser::wants_worktree(&page), cx),
            Command::Host | Command::Model | Command::Effort | Command::Mode => {
                cx.emit(Ask::PutUp(Opening::Chooser(command, page.shown)));
            }
            _ => {}
        }
    }

    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if keys::press(keystroke, false).is_some_and(|press| press.matches(chooser::STAR)) {
            if let Some((on, agent, id)) = self.choosing.starring()
                && let Some(client) = Daemons::global(cx).client()
            {
                client.toggle_favorite(on, agent, id);
            }
            return true;
        }
        if keystroke.modifiers.modified() {
            return false;
        }
        match keystroke.key.as_str() {
            "escape" => match self.defaults.take() {
                Some(project) => cx.emit(Ask::PutUp(Opening::Project(project))),
                None => cx.emit(Ask::Close),
            },
            "up" | "down" => {
                let by = if keystroke.key == "up" { -1 } else { 1 };
                self.choosing.step(Self::models(cx), by);
                self.follow = true;
                cx.notify();
            }
            "enter" => self.choose(window, cx),
            _ => return false,
        }
        true
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        self.choosing.hints(Self::models(cx))
    }

    /// The command of the kind it shows as, whose key puts it away again.
    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState { opened_by: Some(self.choosing.opened_by()), ..KeyState::default() }
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        Some(if self.choosing.searches() { self.input.focus_handle(cx) } else { self.focus.clone() })
    }

    /// Drawn again as the agents' models are listed and the checkouts' branches are told, and as a project's defaults
    /// are refused.
    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        let Heard::Notice(notice) = heard else { return };
        match notice {
            Notice::Changed(Moved::Git | Moved::Machines) if self.choosing.runs_on() => {
                if self.choosing.checkouts_moved(chooser::checkouts(&Page::of(None, cx))) {
                    cx.notify();
                }
            }
            Notice::Changed(Moved::Models) => {
                let models = Self::models(cx);
                if models.revision() != self.drawn {
                    self.drawn = models.revision();
                    self.choosing.listed(models);
                    self.follow = true;
                    cx.notify();
                }
            }
            Notice::Answered { ticket, outcome, last: true }
                if self.saving.is_some_and(|(asked, _)| asked == *ticket) =>
            {
                let Some((_, mode)) = self.saving.take() else { return };
                if matches!(outcome, Outcome::Response(Response::Agent(AgentResponse::DefaultModeSet)))
                    && let Some(client) = Daemons::global(cx).client()
                    && Showing::global(cx).page() == lithium_client::daemons::Page::New(self.choosing.on())
                {
                    client.choose_new_mode(mode);
                    preferences::set_setup(None, cx);
                    cx.emit(Ask::Close);
                } else {
                    self.refusal = Some(match outcome {
                        Outcome::Response(Response::Refused(reason)) => reason.clone(),
                        _ => format!("Cannot save permissions. {DROPPED}"),
                    });
                    cx.notify();
                }
            }
            Notice::Answered { ticket, outcome, .. } if self.setting.contains(ticket) => {
                self.setting.retain(|asked| asked != ticket);
                let reason = match outcome {
                    Outcome::Response(Response::Refused(reason)) => reason.clone(),
                    Outcome::Dropped => DROPPED.to_owned(),
                    _ => return,
                };
                let said = format!("Cannot set its defaults: {reason}");
                cx.emit(Ask::Say(Word::Say(SaidIn::List, said)));
            }
            _ => {}
        }
    }

    fn put_away(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.saving = None;
        self.refusal = None;
    }

    fn opened(&mut self, opening: &Opening, window: &mut Window, cx: &mut Context<Self>) {
        self.defaults = None;
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        if let Opening::Defaults(project) = opening {
            return self.open_defaults(*project, cx);
        }
        let Opening::Chooser(command, thread) = opening else { return };
        let page = Page::of(*thread, cx);
        let models = Self::models(cx);
        if !self.choosing.open(&page, models, *command, *thread) {
            cx.emit(Ask::Close);
            return;
        }
        self.drawn = models.revision();
        self.list.reset(0);
        self.list_shape.clear();
        self.follow = true;
        let Some(client) = Daemons::global(cx).client() else { return };
        if *command == Command::Mode && page.shown.is_none() && preferences::permissions_due(cx) {
            self.choosing.first_permissions(&one_line(&page.machine_name(page.on())));
            client.choose_new_mode(RuntimeMode::ApprovalRequired);
        }
        if self.choosing.runs_on() {
            for at in page.run_on() {
                client.ask_head(at.machine, at.folder);
            }
        }
        for agent in self.choosing.agents() {
            client.refresh_models(self.choosing.on(), agent.clone());
        }
        if self.choosing.is_first_permissions() {
            preferences::await_permissions(page.on(), page.snapshot.new_thread().choices.folder, cx);
        }
        cx.notify();
    }
}

impl Feature for Chooser {
    const PLACE: Place = Place::Dialog;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(chooser::ASKS));
        let typed = cx.subscribe_in(&input, window, |chooser: &mut Self, input, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event {
                chooser.choosing.typed(Self::models(cx), &input.read(cx).value());
                chooser.follow = true;
                cx.notify();
            }
        });
        Self {
            focus: cx.focus_handle(),
            input,
            choosing: chooser::Chooser::default(),
            drawn: Revision::default(),
            list: ListState::new(0, ListAlignment::Top, dialog::TALL),
            list_shape: Vec::new(),
            follow: false,
            setting: Vec::new(),
            saving: None,
            refusal: None,
            defaults: None,
            _typed: typed,
        }
    }
}

impl Render for Chooser {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let models = Self::models(cx);
        let title = self.choosing.title(models);
        let searches = self.choosing.searches();
        let follow = std::mem::take(&mut self.follow);
        let raw_rows: Vec<Row> = if self.saving.is_some() {
            vec![Row::Said("Saving permissions…".to_owned())]
        } else {
            self.choosing.rows(models)
        };
        let mut choice_ordinals = Vec::with_capacity(raw_rows.len());
        let mut shape = Vec::with_capacity(raw_rows.len());
        let mut choice_count = 0usize;
        let mut cursor = None;
        for (at, row) in raw_rows.iter().enumerate() {
            choice_ordinals.push(choice_count);
            match row {
                Row::Heading(_) => shape.push((0, 0)),
                Row::Agent(_) => shape.push((1, 0)),
                Row::Said(said) => shape.push((2, said.len())),
                Row::Choice(choice) => {
                    if self.choosing.on_cursor(choice) {
                        cursor = Some(at);
                    }
                    choice_count += 1;
                    shape.push((3, 0));
                }
            }
        }
        if shape != self.list_shape {
            self.list.reset_with_uniform_height(raw_rows.len(), CHOICE);
            self.list_shape = shape;
        }
        if follow && let Some(at) = cursor {
            self.list.scroll_to_reveal_item(at);
        }
        let clicked = |chooser: &mut Self, at: usize, window: &mut Window, cx: &mut Context<Self>| {
            let Some(choice) = chooser.choosing.choices(Self::models(cx)).into_iter().nth(at) else { return };
            chooser.choosing.point(choice);
            chooser.choose(window, cx);
        };
        let raw_rows = Rc::new(raw_rows);
        let choice_ordinals = Rc::new(choice_ordinals);
        let render_row = cx.processor(move |chooser: &mut Self, at: usize, _window, cx| {
            let Some(row) = raw_rows.get(at) else { return div().into_any_element() };
            let number = choice_ordinals[at];
            let line = match row {
                Row::Heading(heading) => Line::Heading(heading.clone()),
                Row::Agent(name) => Line::Under(name.clone()),
                Row::Said(said) => Line::Said(said.clone()),
                Row::Choice(choice) => {
                    let models = Self::models(cx);
                    let (name, description) = chooser.choosing.named(models, choice);
                    let chosen = chooser.choosing.chosen(models, choice);
                    let on_cursor = chooser.choosing.on_cursor(choice);
                    Line::Choice { name, description, beside: None, chosen, on_cursor }
                }
            };
            choices::draw_line(at, number, line, clicked, cx)
        });
        let field = searches.then(|| dialog::field(Icon::Search, &self.input, cx));
        let rows = dialog::virtual_list(self.list.clone(), move |at, window, cx| render_row(at, window, cx));
        let refusal = self.refusal.as_ref().map(|reason| {
            dialog::said(reason.clone(), cx).text_color(Look::global(cx).colors.error).whitespace_normal()
        });
        dialog::frame(title, None::<&str>, cx).track_focus(&self.focus).children(field).child(rows).children(refusal)
    }
}
