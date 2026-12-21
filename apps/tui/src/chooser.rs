use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOpen, DialogOutcome, DialogSurroundings};
use crate::feature::{self, Answer, Ask, Context, Feature, SaidIn};
use crate::fit::{columns, cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys_line::KeysLine;
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::data::{
    Action, DefaultModel, Defaults, GitStanding, Model, ModelList, ModelOption, OptionValue, Options, RememberedChoice,
    RuntimeMode, Selection,
};
use lithium_client::keys::{Command, Hint, entry_of};
use lithium_client::link::DROPPED;
use lithium_client::machine::{FolderAt, Machine, ProjectAt, ThreadAt};
use lithium_client::models::Catalog;
use lithium_client::response::Response;
use lithium_client::revision::Revision;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::collections::BTreeMap;

#[derive(Debug, PartialEq, Eq)]
pub enum ChooserChoice {
    Back,
    /// From the thread's next message, on the agent of this name; `part` is the part chosen.
    Took {
        agent: String,
        selection: Selection,
        part: Part,
    },
    /// As [`ChooserChoice::Took`], but the chooser stays shown, on how hard the model picked reasons.
    Picked {
        agent: String,
        selection: Selection,
    },
    Defaults(Defaults),
    Machine(Machine),
    /// `true` for a new worktree, `false` for the folder's own checkout.
    Worktree(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Model,
    Mode,
    Plan,
}

pub enum ChooserSubject {
    /// On one agent, or, for a thread that has not started, on any of `agents`.
    Model {
        agents: Vec<String>,
        agent: String,
        selection: Selection,
        reported: Option<String>,
        effort: bool,
    },
    Mode {
        agent: String,
        selection: Selection,
    },
    /// `mode` is the one they start in where the project names none.
    Defaults {
        title: String,
        agents: Vec<String>,
        defaults: Defaults,
        mode: RuntimeMode,
    },
    /// `worktree` is `None` where the folder offers no workspace.
    RunOn {
        machines: Vec<(Machine, String)>,
        on: Machine,
        worktree: Option<bool>,
    },
}

pub fn mode_name(mode: RuntimeMode) -> &'static str {
    match mode {
        RuntimeMode::ApprovalRequired => "Supervised",
        RuntimeMode::AutoAcceptEdits => "Auto-accept edits",
        RuntimeMode::Auto => "Auto",
        RuntimeMode::FullAccess => "Full access",
    }
}

pub fn mode_description(mode: RuntimeMode) -> &'static str {
    match mode {
        RuntimeMode::ApprovalRequired => "Ask before commands and file changes.",
        RuntimeMode::AutoAcceptEdits => "Auto-approve edits, ask before other actions.",
        RuntimeMode::Auto => "Supported providers approve routine actions; others still ask.",
        RuntimeMode::FullAccess => "Allow commands and edits without prompts.",
    }
}

pub const PLAN: &str = "Plan";
const PLAN_DESCRIPTION: &str = "Propose a plan before changing anything.";

const UNSET: &str = "Not set";

pub const CURRENT_CHECKOUT: &str = "Current checkout";
pub const NEW_WORKTREE: &str = "New worktree";

enum ChooserList {
    Model,
    Effort,
    Mode,
    /// `own` is the project's mode, if it names one; `all` is the mode for every project, which they start in where it
    /// names none.
    Defaults {
        title: String,
        own: Option<RuntimeMode>,
        all: RuntimeMode,
    },
    RunOn {
        machines: Vec<(Machine, String)>,
        on: Machine,
        worktree: Option<bool>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Choice {
    /// The agent's name.
    Model(String, Model),
    /// The option's id.
    Value(String, OptionValue),
    Mode(RuntimeMode),
    Plan,
    NoModel,
    NoMode,
    Machine(Machine),
    /// `true` for a new worktree, `false` for the folder's own checkout.
    Worktree(bool),
}

enum Line {
    Heading(String),
    Said(String),
    Choice(Choice),
}

const KEYS: &[Hint] = &[Hint::own("enter", "choose"), Hint::own("esc", "back"), Hint::own("↑↓", "move")];

pub(crate) fn favorite_hint(starred: bool) -> Hint {
    Hint::own("f", if starred { "unfavorite" } else { "favorite" })
}

/// The cursor's mark and the mark of what is chosen.
const MARKS: usize = 4;

pub struct Chooser {
    pub view: View,
    title: Text,
    rows: View,
    keys: Text,
    pub named: KeysLine,
    /// In the daemon's order.
    agents: Vec<String>,
    /// `None` where a project's defaults name no model.
    agent: Option<String>,
    selection: Selection,
    /// By id, as the thread's program reports it.
    reported: Option<String>,
    shows: ChooserList,
    models: Catalog,
    /// Where the catalog stood as the chooser showed, which asks for every agent's models afresh: a list from before
    /// is not shown.
    shown_at: Revision,
    /// Where the catalog stood as the chooser last drew.
    drawn: Revision,
    /// The machine whose models it lists.
    on: Machine,
    /// For the options last chosen with each model.
    remembered: BTreeMap<String, RememberedChoice>,
    /// By the agent's name.
    names: BTreeMap<String, String>,
    cursor: Option<Choice>,
    /// Until the user acts, follow the first available favorite as providers answer.
    placed: bool,
    window: Window<usize>,
    room: Room,
    /// The project whose defaults show.
    defaults: Option<ProjectAt>,
    /// The tickets that a project's defaults set come back under.
    setting: Vec<Ticket>,
    /// The message box that opened the chooser. The pane no longer has the keys when a choice is made.
    thread: Option<ThreadAt>,
}

impl Chooser {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks, models: Catalog) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let view = dialog::content(app, &title, None, &rows, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self {
            view,
            title,
            rows,
            keys,
            named,
            agents: Vec::new(),
            agent: None,
            selection: Selection::default(),
            reported: None,
            shows: ChooserList::Model,
            models,
            shown_at: Revision::default(),
            drawn: Revision::default(),
            on: Machine::HERE,
            remembered: BTreeMap::new(),
            names: BTreeMap::new(),
            cursor: None,
            placed: false,
            window,
            room: room.clone(),
            defaults: None,
            setting: Vec::new(),
            thread: None,
        }
    }

    /// `on` is the machine whose models it lists.
    pub fn show(
        &mut self,
        app: &App,
        on: Machine,
        defaults: Option<ProjectAt>,
        choosing: ChooserSubject,
        remembered: BTreeMap<String, RememberedChoice>,
        names: BTreeMap<String, String>,
    ) {
        (self.shown_at, self.drawn) = (self.models.revision(), self.models.revision());
        (self.on, self.remembered, self.names) = (on, remembered, names);
        self.defaults = defaults;
        self.window.to_first();
        match choosing {
            ChooserSubject::Model { agents, agent, selection, reported, effort } => {
                (self.cursor, self.placed) = (None, false);
                (self.agents, self.agent, self.selection, self.reported) = (agents, Some(agent), selection, reported);
                self.shows = if effort { ChooserList::Effort } else { ChooserList::Model };
            }
            ChooserSubject::Mode { agent, selection } => {
                (self.cursor, self.placed) = (Some(Choice::Mode(selection.mode)), true);
                (self.agents, self.agent, self.selection, self.reported) = (Vec::new(), Some(agent), selection, None);
                self.shows = ChooserList::Mode;
            }
            ChooserSubject::Defaults { title, agents, defaults, mode } => {
                (self.cursor, self.placed) = (Some(Choice::NoModel), true);
                let (agent, selection) = match defaults.model {
                    Some(DefaultModel { agent, model, options }) => {
                        (Some(agent), Selection { model: Some(model), options, ..Selection::default() })
                    }
                    None => (None, Selection::default()),
                };
                (self.agents, self.agent, self.selection, self.reported) = (agents, agent, selection, None);
                self.shows = ChooserList::Defaults { title, own: defaults.mode, all: mode };
            }
            ChooserSubject::RunOn { machines, on, worktree } => {
                let current = machines.iter().find(|(machine, _)| *machine == on).or_else(|| machines.first());
                (self.cursor, self.placed) = (current.map(|(machine, _)| Choice::Machine(*machine)), true);
                (self.agents, self.agent, self.selection, self.reported) =
                    (Vec::new(), None, Selection::default(), None);
                self.shows = ChooserList::RunOn { machines, on, worktree };
            }
        }
        self.view.visible(true);
        self.draw(app);
    }

    pub fn agents(&self) -> &[String] {
        &self.agents
    }

    fn place(&mut self) {
        if self.placed {
            return;
        }
        if matches!(self.shows, ChooserList::Effort) {
            self.cursor = self.reasoning();
            return;
        }
        for agent in &self.agents {
            if let Some(model) = self.listed_models(agent).into_iter().find(|m| self.favorite(agent, m)) {
                self.cursor = Some(Choice::Model(agent.clone(), model));
                return;
            }
        }
        if let Some((agent, model)) = self.current()
            && let Some(listed) = self.listed_models(&agent).into_iter().find(|listed| listed.id == model)
        {
            self.cursor = Some(Choice::Model(agent, listed));
        }
    }

    pub fn key(&mut self, app: &App, key: &KeyEvent, back: bool) -> Option<ChooserChoice> {
        let choices = self.choices(app);
        let at = choices.iter().position(|choice| Some(choice) == self.cursor.as_ref());
        let by: isize = match () {
            () if key.matches("escape") || back => return Some(ChooserChoice::Back),
            () if key.matches("up") => -1,
            () if key.matches("down") => 1,
            () if key.matches("enter") => {
                let chose = self.take(&choices[at?]);
                self.placed = true;
                self.draw(app);
                return chose;
            }
            () => return None,
        };
        let to = at.map_or(0, |at| at.saturating_add_signed(by).min(choices.len().saturating_sub(1)));
        if let Some(choice) = choices.get(to) {
            (self.cursor, self.placed) = (Some(choice.clone()), true);
            self.draw(app);
        }
        None
    }

    fn take(&mut self, choice: &Choice) -> Option<ChooserChoice> {
        let current = self.current();
        match choice {
            // The same model keeps its own options; another brings those last chosen with it.
            Choice::Model(agent, model) if current.as_ref().is_some_and(|(of, on)| of == agent && *on == model.id) => {
                self.selection.model = Some(model.id.clone());
            }
            Choice::Model(agent, model) => {
                let remembered = self.remembered.get(agent).map(|remembered| remembered.options_of(&model.id));
                self.selection.options = if self.defaults() { Options::new() } else { remembered.unwrap_or_default() };
                (self.agent, self.selection.model) = (Some(agent.clone()), Some(model.id.clone()));
            }
            Choice::Value(option, value) => {
                // Pin the model even when it was implicit in the provider default.
                self.selection.model = current.map(|(_, model)| model);
                self.selection.options.insert(option.clone(), value.clone());
            }
            Choice::Mode(mode) => match &mut self.shows {
                ChooserList::Defaults { own, .. } => *own = Some(*mode),
                _ => self.selection.mode = *mode,
            },
            Choice::Plan => self.selection.plan = !self.selection.plan,
            Choice::NoModel => (self.agent, self.selection) = (None, Selection::default()),
            Choice::NoMode => {
                let ChooserList::Defaults { own, .. } = &mut self.shows else { return None };
                *own = None;
            }
            Choice::Machine(machine) => return Some(ChooserChoice::Machine(*machine)),
            Choice::Worktree(worktree) => return Some(ChooserChoice::Worktree(*worktree)),
        }
        let ChooserList::Defaults { own, .. } = &self.shows else {
            let (agent, selection) = (self.agent.clone()?, self.selection.clone());
            if let (Choice::Model(..), Some(level)) = (choice, self.reasoning()) {
                self.shows = ChooserList::Effort;
                self.window.to_first();
                self.cursor = Some(level);
                return Some(ChooserChoice::Picked { agent, selection });
            }
            let part = match choice {
                Choice::Mode(_) => Part::Mode,
                Choice::Plan => Part::Plan,
                _ => Part::Model,
            };
            return Some(ChooserChoice::Took { agent, selection, part });
        };
        let model = self.agent.clone().zip(self.selection.model.clone());
        let model = model.map(|(agent, model)| DefaultModel { agent, model, options: self.selection.options.clone() });
        Some(ChooserChoice::Defaults(Defaults { model, mode: *own }))
    }

    fn current(&self) -> Option<(String, String)> {
        let agent = self.agent.clone()?;
        if let Some(model) = &self.selection.model {
            return Some((agent, model.clone()));
        }
        let list = self.list(&agent);
        let Some(ModelList::Listed { models, default, .. }) = list.as_ref() else { return None };
        let id = |id: Option<&String>| id.filter(|id| models.iter().any(|model| model.id == **id)).cloned();
        let model = (!self.defaults()).then(|| id(self.reported.as_ref()).or_else(|| id(default.as_ref())));
        Some((agent, model.flatten()?))
    }

    fn defaults(&self) -> bool {
        matches!(self.shows, ChooserList::Defaults { .. })
    }

    /// `None` until the agent's models are listed since the chooser showed.
    fn list(&self, agent: &str) -> Option<ModelList> {
        let listed = self.models.listed_at(self.on, agent).is_some_and(|at| at > self.shown_at);
        listed.then(|| self.models.list(self.on, agent)).flatten()
    }

    fn listed_models(&self, agent: &str) -> Vec<Model> {
        match self.list(agent) {
            Some(ModelList::Listed { models, .. }) => models,
            _ => Vec::new(),
        }
    }

    fn favorite(&self, agent: &str, model: &Model) -> bool {
        self.models.favorite(self.on, agent, &model.id)
    }

    fn offered(&self) -> Vec<ModelOption> {
        let Some((agent, model)) = self.current() else { return Vec::new() };
        match self.list(&agent) {
            Some(ModelList::Listed { mut options, .. }) => options.remove(&model).unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// The first option is how hard the model reasons, which its provider lists first.
    fn reasoning(&self) -> Option<Choice> {
        let offered = self.offered();
        let option = offered.first()?;
        let values: Vec<Choice> =
            option.values.iter().map(|value| Choice::Value(option.id.clone(), value.clone())).collect();
        values.iter().find(|choice| self.chosen(choice)).or(values.first()).cloned()
    }

    fn lines(&self, app: &App, inside: usize) -> Vec<Line> {
        let mut lines = Vec::new();
        let modes = |choice: fn(RuntimeMode) -> Choice| RuntimeMode::ALL.map(move |mode| Line::Choice(choice(mode)));
        let heading = || Line::Heading("Permission mode".to_owned());
        match &self.shows {
            ChooserList::Model => self.model_lines(app, inside, &mut lines),
            ChooserList::Effort => {
                self.option_lines(app, &mut lines);
                if lines.is_empty() {
                    let message = match self.agent.as_ref().and_then(|agent| self.list(agent)) {
                        None => "Asking the agent for its options.".to_owned(),
                        Some(ModelList::Unavailable { reason }) => shown_reason(app, &reason),
                        Some(_) if self.current().is_none() => "Choose a model with /model first.".to_owned(),
                        Some(_) => "This model has no adjustable options.".to_owned(),
                    };
                    lines.extend(wrapped(app, &message, inside).into_iter().map(Line::Said));
                }
            }
            ChooserList::Mode => {
                lines.push(heading());
                lines.extend(modes(Choice::Mode));
                lines.extend([Line::Heading(PLAN.to_owned()), Line::Choice(Choice::Plan)]);
            }
            ChooserList::Defaults { .. } => {
                self.option_lines(app, &mut lines);
                self.model_lines(app, inside, &mut lines);
                lines.extend([heading(), Line::Choice(Choice::NoMode)]);
                lines.extend(modes(Choice::Mode));
            }
            ChooserList::RunOn { machines, worktree, .. } => {
                lines.push(Line::Heading("Run on".to_owned()));
                lines.extend(machines.iter().map(|(machine, _)| Line::Choice(Choice::Machine(*machine))));
                if worktree.is_some() {
                    lines.push(Line::Heading("Workspace".to_owned()));
                    lines.extend([false, true].map(|worktree| Line::Choice(Choice::Worktree(worktree))));
                }
            }
        }
        lines
    }

    fn option_lines(&self, app: &App, lines: &mut Vec<Line>) {
        for option in self.offered() {
            lines.push(Line::Heading(one_line(app, &option.label)));
            lines.extend(
                option.values.iter().map(|value| Line::Choice(Choice::Value(option.id.clone(), value.clone()))),
            );
        }
    }

    fn model_lines(&self, app: &App, inside: usize, lines: &mut Vec<Line>) {
        let mut favorites = Vec::new();
        let mut others = Vec::new();
        for agent in &self.agents {
            let list = self.list(agent);
            let mut rows = Vec::new();
            let said = match list {
                None => Some("Asking the agent which models it offers.".to_owned()),
                Some(ModelList::Unavailable { reason }) => Some(shown_reason(app, &reason)),
                Some(ModelList::Listed { models, .. }) if models.is_empty() => Some("The agent lists none.".to_owned()),
                Some(ModelList::Listed { models, .. }) => {
                    for model in models {
                        let target = if self.favorite(agent, &model) { &mut favorites } else { &mut rows };
                        target.push(Line::Choice(Choice::Model(agent.clone(), model)));
                    }
                    None
                }
            };
            if self.agents.len() > 1 && (said.is_some() || !rows.is_empty()) {
                let name = self.names.get(agent).unwrap_or(agent);
                others.push(Line::Heading(format!("  {}", one_line(app, name))));
            }
            others.extend(said.iter().flat_map(|said| wrapped(app, said, inside)).map(Line::Said));
            others.extend(rows);
        }
        if !favorites.is_empty() {
            lines.push(Line::Heading("Favorites".to_owned()));
            lines.extend(favorites);
        }
        if !others.is_empty() || self.defaults() {
            if self.defaults() || !lines.is_empty() {
                lines.push(Line::Heading("Model".to_owned()));
            }
            if self.defaults() {
                lines.push(Line::Choice(Choice::NoModel));
            }
            lines.extend(others);
        }
    }

    fn choices(&self, app: &App) -> Vec<Choice> {
        // How the chooser's words wrap changes none of its choices.
        let lines = self.lines(app, usize::MAX);
        lines.into_iter().filter_map(|line| if let Line::Choice(choice) = line { Some(choice) } else { None }).collect()
    }

    fn chosen(&self, choice: &Choice) -> bool {
        match choice {
            Choice::Model(agent, model) => self.current().is_some_and(|(of, on)| of == *agent && on == model.id),
            // An option with no value chosen holds its default.
            Choice::Value(option, value) => match self.selection.options.get(option) {
                Some(chosen) => chosen.id == value.id,
                None => value.default,
            },
            Choice::Mode(mode) => match &self.shows {
                ChooserList::Defaults { own, .. } => *own == Some(*mode),
                _ => self.selection.mode == *mode,
            },
            Choice::Plan => self.selection.plan,
            Choice::NoModel => self.agent.is_none(),
            Choice::NoMode => matches!(self.shows, ChooserList::Defaults { own: None, .. }),
            Choice::Machine(machine) => matches!(self.shows, ChooserList::RunOn { on, .. } if on == *machine),
            Choice::Worktree(chosen) => {
                matches!(self.shows, ChooserList::RunOn { worktree: Some(worktree), .. } if worktree == *chosen)
            }
        }
    }

    fn named(&self, app: &App, choice: &Choice) -> (String, String) {
        match choice {
            Choice::Model(agent, model) => {
                let mut name = one_line(app, &model.name);
                if self.favorite(agent, model) {
                    name = format!("★ {name}");
                    if self.agents.len() > 1 {
                        let account = one_line(app, self.names.get(agent).unwrap_or(agent));
                        name.push_str(&format!(" · {account}"));
                    }
                }
                (name, one_line(app, &model.description))
            }
            Choice::Value(_, value) => (one_line(app, &value.label), one_line(app, &value.description)),
            Choice::Mode(mode) => (mode_name(*mode).to_owned(), mode_description(*mode).to_owned()),
            Choice::Plan => (PLAN.to_owned(), PLAN_DESCRIPTION.to_owned()),
            Choice::NoModel => (UNSET.to_owned(), "Start on the agent and model last used.".to_owned()),
            Choice::NoMode => {
                let all = match self.shows {
                    ChooserList::Defaults { all, .. } => all,
                    _ => RuntimeMode::default(),
                };
                (UNSET.to_owned(), format!("Start in {}, as every project does.", mode_name(all)))
            }
            Choice::Machine(machine) => {
                let ChooserList::RunOn { machines, .. } = &self.shows else { return Default::default() };
                let name = machines.iter().find(|(listed, _)| listed == machine).map(|(_, name)| name.as_str());
                (one_line(app, name.unwrap_or_default()), String::new())
            }
            Choice::Worktree(false) => (CURRENT_CHECKOUT.to_owned(), "Work in the folder as it is.".to_owned()),
            Choice::Worktree(true) => {
                (NEW_WORKTREE.to_owned(), "Start on a new branch, in a worktree of its own.".to_owned())
            }
        }
    }

    pub fn draw(&mut self, app: &App) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let title = match &self.shows {
            ChooserList::Model => "Model".to_owned(),
            ChooserList::Effort => match self.current() {
                Some((agent, id)) => {
                    let list = self.list(&agent);
                    let name = list.as_ref().and_then(|list| list.model(&id)).map_or(&id, |model| &model.name);
                    format!("Effort · {}", one_line(app, name))
                }
                None => "Effort".to_owned(),
            },
            ChooserList::Mode => "Permissions".to_owned(),
            ChooserList::Defaults { title, .. } => format!("New threads in {}", one_line(app, title)),
            ChooserList::RunOn { machines, on, .. } if !machines.iter().any(|(machine, _)| machine == on) => {
                "Machine unavailable · Choose a checkout".to_owned()
            }
            ChooserList::RunOn { .. } => "Run context".to_owned(),
        };
        self.title.set_text(cut_end(app, &title, inside));
        let mut keys = if matches!(self.shows, ChooserList::Effort) && self.cursor.is_none() {
            vec![Hint::own("esc", "back")]
        } else {
            KEYS.to_vec()
        };
        if let Some(Choice::Model(agent, model)) = &self.cursor {
            keys.insert(1, favorite_hint(self.favorite(agent, model)));
        }
        self.keys.set_text(self.named.row(app, keys, usize::from(width)));
        let lines: Vec<ChooserLine> = self
            .lines(app, inside)
            .into_iter()
            .map(|line| match line {
                Line::Heading(heading) => ChooserLine::Heading(heading),
                Line::Said(said) => ChooserLine::Said(said),
                Line::Choice(choice) => {
                    let (name, description) = self.named(app, &choice);
                    let on_cursor = Some(&choice) == self.cursor.as_ref();
                    ChooserLine::Choice { name, description, chosen: self.chosen(&choice), on_cursor }
                }
            })
            .collect();
        let room = usize::from(height).saturating_sub(1 + self.named.rows());
        draw_choices(app, &self.rows, &lines, &self.window, room, inside, &theme);
    }
}

fn checkouts(app: &App, model: &feature::Model) -> Vec<(Machine, String)> {
    model
        .run_on()
        .into_iter()
        .map(|at| {
            let name = model.machine_name(at.machine);
            let label = match model.checkout_head(&at) {
                Some(GitStanding::At(head)) => {
                    format!("{name} · {}", crate::list::branch_shown(app, Some(&head), false))
                }
                Some(GitStanding::Outside) => name,
                Some(GitStanding::Unsaid) => format!("{name} · branch unknown"),
                None => format!("{name} · checking branch"),
            };
            (at.machine, label)
        })
        .collect()
}

impl Chooser {
    pub fn open(
        &mut self,
        app: &App,
        command: Command,
        thread: Option<ThreadAt>,
        around: &mut dyn DialogSurroundings,
    ) -> DialogOutcome {
        let model = around.model();
        let model = thread.map_or(model, |id| model.for_thread(id));
        let (on, offered) = (model.on(), model.offered(model.on()));
        let subject = match (command, choosing(&model, command)) {
            (Command::Host, _) => {
                let machines = checkouts(app, &model);
                let worktree = (model.reachable() && model.offers_worktree()).then(|| wants_worktree(&model));
                ChooserSubject::RunOn { machines, on, worktree }
            }
            (_, None) => return DialogOutcome::Close,
            (Command::Mode, Some((selection, agent))) => ChooserSubject::Mode { agent, selection },
            (_, Some((selection, agent))) => {
                let effort = command == Command::Effort;
                let agents = match &offered {
                    Some(offered) if !effort => offered.offered_to_choose(Some(&agent)),
                    _ => vec![agent.clone()],
                };
                let shown = model.thread_shown().filter(|thread| thread.agent == agent);
                let reported = shown.and_then(|thread| thread.settings.model.as_deref().map(str::to_owned));
                ChooserSubject::Model { agents, agent, selection, reported, effort }
            }
        };
        let remembered = offered.as_ref().map(|offered| offered.remembered.clone()).unwrap_or_default();
        let names = offered.as_ref().map(|offered| offered.names()).unwrap_or_default();
        if matches!(subject, ChooserSubject::RunOn { .. }) {
            for at in around.model().run_on() {
                around.daemons().ask_head(at.machine, at.folder);
            }
        }
        self.thread = thread;
        self.show(app, on, None, subject, remembered, names);
        for agent in self.agents.clone() {
            let _ = around.daemons().refresh_models(on, agent);
        }
        DialogOutcome::Took
    }

    fn apply(&self, cx: &mut dyn DialogSurroundings, agent: String, selection: Selection, part: Part) {
        let daemons = cx.daemons();
        if let Some(id) = self.thread {
            if daemons.thread(id).is_some() {
                daemons.choose(id, agent, selection);
            }
            return;
        }
        match part {
            Part::Mode => daemons.choose_new_mode(selection.mode),
            Part::Plan => daemons.choose_new_plan(selection.plan),
            Part::Model => daemons.choose_new_model(agent, selection),
        }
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
        Some(match self.shows {
            ChooserList::Effort => Command::Effort,
            ChooserList::Mode => Command::Mode,
            ChooserList::RunOn { .. } => Command::Host,
            ChooserList::Model | ChooserList::Defaults { .. } => Command::Model,
        })
    }

    fn about_the_thread(&self) -> bool {
        true
    }

    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        if key.matches("f")
            && !back
            && let Some(Choice::Model(agent, model)) = &self.cursor
        {
            self.placed = true;
            around.daemons().toggle_favorite(self.on, agent, &model.id);
            return DialogOutcome::Took;
        }
        match Chooser::key(self, app, key, back) {
            Some(ChooserChoice::Took { agent, selection, part }) => {
                self.apply(around, agent, selection, part);
                around.close();
                DialogOutcome::Took
            }
            Some(ChooserChoice::Picked { agent, selection }) => {
                self.apply(around, agent, selection, Part::Model);
                DialogOutcome::Took
            }
            Some(ChooserChoice::Machine(machine)) => {
                around.close();
                let run_on = around.model().run_on();
                if let Some(FolderAt { machine, folder }) = run_on.into_iter().find(|at| at.machine == machine) {
                    around.queue(Ask::MoveNew { machine, folder });
                }
                DialogOutcome::Took
            }
            Some(ChooserChoice::Worktree(worktree)) => {
                around.close();
                let model = around.model();
                if wants_worktree(&model) != worktree && self.available(app, Command::Worktree, &model) {
                    want_worktree(around, worktree);
                }
                DialogOutcome::Took
            }
            Some(ChooserChoice::Back) if self.defaults.take().is_some() => DialogOutcome::Settings(None),
            Some(ChooserChoice::Back) => DialogOutcome::Close,
            Some(ChooserChoice::Defaults(defaults)) => {
                let project = self.defaults.expect("the chooser sets defaults only of the project it shows");
                if let Ok(ticket) = around.daemons().set_project_defaults(project, defaults) {
                    around.hear(ticket);
                    self.setting.push(ticket);
                }
                DialogOutcome::Took
            }
            None => DialogOutcome::Took,
        }
    }

    fn point(&mut self, app: &App, row: RowClick) -> Option<PointerAction> {
        let choice = self.window.pointed(row).and_then(|at| self.choices(app).into_iter().nth(at))?;
        (self.cursor, self.placed) = (Some(choice), true);
        Some(PointerAction::enter())
    }

    fn draw(&mut self, app: &App, _: &dyn DialogSurroundings) {
        Chooser::draw(self, app);
    }
}

impl Feature for Chooser {
    fn available(&self, _: &App, command: Command, model: &feature::Model) -> bool {
        match command {
            Command::Model | Command::Effort | Command::Mode => can_choose(model, command),
            Command::Worktree => !model.unsent().starting() && model.offers_worktree(),
            Command::Host | Command::CycleHost => !model.unsent().starting() && model.can_change_host(),
            _ => false,
        }
    }

    fn title(&self, _: &App, command: Command, model: &feature::Model) -> &'static str {
        match command {
            Command::Model if model.needs_provider() => "Choose providers",
            Command::Worktree if wants_worktree(model) => "Start without a worktree",
            command => entry_of(command).title,
        }
    }

    fn run(&mut self, _: &App, command: Command, cx: &mut dyn Context) {
        match command {
            Command::Model if cx.model().needs_provider() => cx.queue(Ask::Providers(cx.model().on())),
            Command::Worktree => want_worktree(cx, !wants_worktree(&cx.model())),
            Command::CycleHost => {
                let model = cx.model();
                let machines = model.run_on();
                let next = machines.iter().position(|at| at.machine == model.on()).map_or(0, |at| at + 1);
                if let Some(FolderAt { machine, folder }) = machines.into_iter().cycle().nth(next) {
                    cx.queue(Ask::MoveNew { machine, folder });
                }
            }
            Command::Host | Command::Model | Command::Effort | Command::Mode => {
                cx.queue(Ask::OpenDialog(DialogOpen::Chooser(command, cx.model().shown())));
            }
            _ => {}
        }
    }

    /// Drawn again as the agents' models are listed, while it has the keys.
    fn refresh(&mut self, app: &App, cx: &mut dyn Context) -> bool {
        if let ChooserList::RunOn { machines, .. } = &mut self.shows {
            if !cx.model().has_keys() {
                return false;
            }
            let latest = checkouts(app, &cx.model());
            if *machines == latest {
                return false;
            }
            *machines = latest;
            self.draw(app);
            return true;
        }
        let catalog = self.models.revision();
        if catalog == self.drawn || !cx.model().has_keys() {
            return false;
        }
        self.drawn = catalog;
        self.place();
        self.draw(app);
        true
    }

    fn heard(&mut self, app: &App, ticket: Ticket, _: Machine, answer: Answer, cx: &mut dyn Context) {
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

pub fn can_choose(model: &feature::Model, command: Command) -> bool {
    (command == Command::Model && model.needs_provider())
        || (choosing(model, command).is_some() && (model.shown().is_none() || model.allows(Action::Send)))
}

/// What the page's thread, or its new thread, runs on, and its agent, while it can be chosen.
fn choosing(model: &feature::Model, command: Command) -> Option<(Selection, String)> {
    if !model.reachable() || model.unsent().starting() {
        return None;
    }
    let agent = model.agent()?;
    if let Some(offered) = model.offered(model.on())
        && offered.accounts.iter().any(|account| account.id == agent && !account.active())
    {
        // Let the user redirect an unsent draft or a thread explicitly, without silently switching where it goes.
        if command != Command::Model || !offered.accounts.iter().any(|account| account.active()) {
            return None;
        }
        let new = model.unsent().new_thread();
        let (mode, plan) = match model.shown() {
            Some(_) => model.selection().map(|held| (held.mode, held.plan))?,
            None => (new.mode.unwrap_or(offered.default_mode), new.plan.unwrap_or(false)),
        };
        return Some((Selection { mode, plan, ..Selection::default() }, agent));
    }
    Some((model.selection()?, agent))
}

fn wants_worktree(model: &feature::Model) -> bool {
    model.shown().is_none() && model.unsent().new_thread().worktree
}

fn want_worktree(cx: &mut (impl Context + ?Sized), wants: bool) {
    cx.daemons().want_new_worktree(wants);
    cx.queue(Ask::ShowWorktree(wants));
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
    use lithium_protocol::request;
    use lithium_protocol::{
        Account, ClientMessage, ItemId, Limits, Options, Project, Setting, Settings, Thread, ThreadEvent,
        WorkspaceUpdate,
    };
    use opentui::testing::TestApp;

    fn model(id: &str) -> Model {
        Model { id: id.to_owned(), name: id.to_owned(), description: "The same reply.".to_owned() }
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
        app.press("alt+m");
        app.proxy().send(models_offered("test", listed(None))).unwrap();
        choose_shown(app, named);
    }

    fn choose_mode(app: &TestApp, mode: RuntimeMode) {
        app.press("alt+y");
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
            missing_programs: Vec::new(),
            name: agent.clone(),
            arguments: None,
            limits: Limits::NoSource,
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
        app.press("ctrl+alt+a");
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
        app.press("alt+o");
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

        app.press("alt+m");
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
        let attachments = Vec::new();
        let waits =
            ThreadEvent::MessageWaiting { item, text, send_id, agent, selection, attachments, held, unattended };
        app.proxy().send(event(waits)).unwrap();
        settled(&app);
        assert_eq!(on(&sends("And then this")), chosen);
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
                app.press("alt+m");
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

        app.press("alt+m");
        app.press("alt+y");
        let frame = settled(&app);

        assert!(runs_on(&frame).contains("gpt-5"), "{frame}");
        assert!(!frame.contains("Full access") && !frame.contains("alt+m") && !frame.contains("alt+y"), "{frame}");
        assert!(sent.borrow().is_empty(), "{:?}", sent.borrow());
    }
}
