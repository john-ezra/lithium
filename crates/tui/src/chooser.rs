//! The chooser, shown as a dialog in one of three ways. As the model picker, which alt+m shows, it holds the options
//! the provider offers beside the model chosen and the models the thread's agent lists, or, for a thread yet to
//! start, every agent's, as T3 Code's model picker does; the command `composer.effort`, which has no key of its own,
//! shows it on how hard the model reasons. As the permissions, which alt+a shows, it holds the four permission modes,
//! as T3 Code's Permissions control does, and Plan, which overrides the mode while it is on. Choosing changes what
//! the interface holds for the thread and goes back to it, but for a model that offers options, which moves the
//! cursor to how hard it reasons, as T3 Code's picker moves to the levels of the model picked; the choice goes to the
//! daemon with the next message. The same chooser, from a project in Settings, holds both, to set what the project's
//! new threads start on, as T3 Code's project settings for new threads do, each choice sent as it is made. As the run
//! context, which alt+h shows for a thread yet to start, it holds the machines the thread can start on and, where the
//! thread's folder is in a Git repository, its workspace, as T3 Code's run context menu holds them.

use crate::click::{Clicked, Clicks, Pointed};
use crate::dialog;
use crate::fit::{columns, cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::machine::Machine;
use crate::window::Window;
use lithium_protocol::{
    DefaultModel, Defaults, Model, ModelList, ModelOption, OptionValue, Options, Remembered, RuntimeMode, Selection,
};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::collections::BTreeMap;

/// What the user chose in the chooser.
#[derive(Debug, PartialEq, Eq)]
pub enum Chose {
    /// Back to the page it covers.
    Back,
    /// Back to the thread, to run on this, on the agent of this name, from its next message, `part` of it being what
    /// was chosen.
    Took { agent: String, selection: Selection, part: Part },
    /// As [`Chose::Took`], the chooser staying shown on how hard the model picked reasons, as T3 Code's picker moves
    /// to the levels of the model picked.
    Picked { agent: String, selection: Selection },
    /// What the new threads of the project are now to start on, the chooser staying shown.
    Defaults(Defaults),
    /// Back to the thread yet to start, to start on this machine.
    Machine(Machine),
    /// Back to the thread yet to start, to start in a new worktree, or in its folder's own checkout.
    Worktree(bool),
}

/// The part of what a thread runs on that a choice is of, which T3 Code keeps apart for a thread yet to start: its
/// model with the options beside it, its runtime mode, and its interaction mode, Plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Model,
    Mode,
    Plan,
}

/// What the chooser is choosing for.
pub enum Choosing {
    /// The model a thread runs on from its next message, and its options: on one agent, or, for a thread that has not
    /// started, on any of `agents`, as T3 Code's picker offers every provider until a thread starts and then only its
    /// own.
    Model {
        agents: Vec<String>,
        agent: String,
        selection: Selection,
        /// The model the agent's program says the thread runs on, by its id, if it has said.
        reported: Option<String>,
        /// Whether the cursor starts on how hard the model reasons, as T3 Code's `composer.effort` opens its picker,
        /// rather than on the model.
        effort: bool,
    },
    /// The permission mode and Plan a thread on `agent` runs in from its next message.
    Mode { agent: String, selection: Selection },
    /// What the new threads of the project titled `title` start on, on any of `agents`, as T3 Code's project
    /// overrides for new threads set it, `mode` being the one they start in where a project names none.
    Defaults { title: String, agents: Vec<String>, defaults: Defaults, mode: RuntimeMode },
    /// Where a thread yet to start runs: on `on`, of `machines`, each with its name, in the order T3 Code lists them;
    /// and, where its folder offers a workspace, in a new worktree or not, as `worktree` says.
    RunOn { machines: Vec<(Machine, String)>, on: Machine, worktree: Option<bool> },
}

/// A mode's name, as T3 Code names it.
pub fn mode_name(mode: RuntimeMode) -> &'static str {
    match mode {
        RuntimeMode::ApprovalRequired => "Supervised",
        RuntimeMode::AutoAcceptEdits => "Auto-accept edits",
        RuntimeMode::Auto => "Auto",
        RuntimeMode::FullAccess => "Full access",
    }
}

/// What a mode does, as T3 Code says.
pub fn mode_description(mode: RuntimeMode) -> &'static str {
    match mode {
        RuntimeMode::ApprovalRequired => "Ask before commands and file changes.",
        RuntimeMode::AutoAcceptEdits => "Auto-approve edits, ask before other actions.",
        RuntimeMode::Auto => "Supported providers approve routine actions; others still ask.",
        RuntimeMode::FullAccess => "Allow commands and edits without prompts.",
    }
}

/// What Plan is called, and what it does.
pub const PLAN: &str = "Plan";
const PLAN_DESCRIPTION: &str = "Propose a plan before changing anything.";

/// What a project's default that is not set is called.
const UNSET: &str = "Not set";

/// What T3 Code calls the two workspaces a thread yet to start may run in.
pub const CURRENT_CHECKOUT: &str = "Current checkout";
pub const NEW_WORKTREE: &str = "New worktree";

/// Which of its sections the chooser shows, and for what.
enum Shows {
    /// A thread's model and that model's options.
    Model,
    /// A thread's permission mode and Plan.
    Mode,
    /// Both, for the new threads of the project titled `title`, with its own mode, if it names one, and the mode for
    /// every project, which they start in where it names none.
    Defaults { title: String, own: Option<RuntimeMode>, all: RuntimeMode },
    /// The machines a thread yet to start can run on, and its workspace, as [`Choosing::RunOn`] holds them.
    RunOn { machines: Vec<(Machine, String)>, on: Machine, worktree: Option<bool> },
}

/// One of the chooser's choices.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Choice {
    /// A model of the agent of this name.
    Model(String, Model),
    /// A value of the option of this id.
    Value(String, OptionValue),
    Mode(RuntimeMode),
    Plan,
    /// No model of the project's own.
    NoModel,
    /// No mode of the project's own.
    NoMode,
    Machine(Machine),
    /// A new worktree, or the folder's own checkout.
    Worktree(bool),
}

/// A line of the chooser.
enum Line {
    Heading(String),
    Said(String),
    Choice(Choice),
}

/// The keys that work in the chooser, the most important first.
const KEYS: &[Hint] =
    &[Hint::own("enter", "choose"), Hint::own("esc", "back"), Hint::own("↑↓", "move"), Hint::own("ctrl+c", "quit")];

/// The columns before a choice's name: the cursor's mark and the mark of what is chosen.
const MARKS: usize = 4;

pub struct Chooser {
    pub view: View,
    title: Text,
    rows: View,
    keys: Text,
    /// What the keys line names, which the keys view lists whole.
    pub named: KeysLine,
    /// The agents whose models are offered, in the daemon's order.
    agents: Vec<String>,
    /// The agent of what is chosen, if any is: none where a project's defaults name no model.
    agent: Option<String>,
    /// What is chosen of the model and its options, and, for a thread, of the mode and Plan.
    selection: Selection,
    /// The model the thread's program says it runs on, by its id.
    reported: Option<String>,
    shows: Shows,
    /// The models each agent lists, once the daemon has said.
    models: BTreeMap<String, ModelList>,
    /// What the daemon remembers of the user's choices on each agent, for the options last chosen with each model.
    remembered: BTreeMap<String, Remembered>,
    /// The name of each agent's account, by the agent's name, which heads its models.
    names: BTreeMap<String, String>,
    /// The choice under the cursor, once it is on one.
    cursor: Option<Choice>,
    /// Whether the cursor has been put on the model in use, or moved by the user, since the chooser showed.
    placed: bool,
    /// Whether the cursor is to be put on how hard the model in use reasons rather than on the model, once listed.
    effort: bool,
    /// Which of the chooser's lines show.
    window: Window<usize>,
    /// Where it draws.
    room: Room,
}

impl Chooser {
    /// A chooser, hidden.
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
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
            shows: Shows::Model,
            models: BTreeMap::new(),
            remembered: BTreeMap::new(),
            names: BTreeMap::new(),
            cursor: None,
            placed: false,
            effort: false,
            window,
            room: room.clone(),
        }
    }

    /// Shows the chooser on `choosing`, with the models yet to be listed, and what the daemon remembers of the user's
    /// choices on each agent as `remembered`, and the name of each agent's account as `names`.
    pub fn show(
        &mut self,
        app: &App,
        choosing: Choosing,
        remembered: BTreeMap<String, Remembered>,
        names: BTreeMap<String, String>,
    ) {
        (self.models, self.remembered, self.names) = (BTreeMap::new(), remembered, names);
        self.window.to_first();
        match choosing {
            Choosing::Model { agents, agent, selection, reported, effort } => {
                // Until the model in use is listed, as T3 Code's picker opens on it.
                (self.cursor, self.placed, self.effort) = (None, false, effort);
                (self.agents, self.agent, self.selection, self.reported) = (agents, Some(agent), selection, reported);
                self.shows = Shows::Model;
            }
            Choosing::Mode { agent, selection } => {
                (self.cursor, self.placed, self.effort) = (Some(Choice::Mode(selection.mode)), true, false);
                (self.agents, self.agent, self.selection, self.reported) = (Vec::new(), Some(agent), selection, None);
                self.shows = Shows::Mode;
            }
            Choosing::Defaults { title, agents, defaults, mode } => {
                (self.cursor, self.placed, self.effort) = (Some(Choice::NoModel), true, false);
                let (agent, selection) = match defaults.model {
                    Some(DefaultModel { agent, model, options }) => {
                        (Some(agent), Selection { model: Some(model), options, ..Selection::default() })
                    }
                    None => (None, Selection::default()),
                };
                (self.agents, self.agent, self.selection, self.reported) = (agents, agent, selection, None);
                self.shows = Shows::Defaults { title, own: defaults.mode, all: mode };
            }
            Choosing::RunOn { machines, on, worktree } => {
                (self.cursor, self.placed, self.effort) = (Some(Choice::Machine(on)), true, false);
                (self.agents, self.agent, self.selection, self.reported) =
                    (Vec::new(), None, Selection::default(), None);
                self.shows = Shows::RunOn { machines, on, worktree };
            }
        }
        self.view.visible(true);
        self.draw(app);
    }

    pub fn hide(&mut self) {
        self.view.visible(false);
    }

    /// Whether the chooser shows a thread's permission mode and Plan, and nothing of its model.
    pub fn shows_modes_only(&self) -> bool {
        matches!(self.shows, Shows::Mode)
    }

    /// Whether the chooser shows where a thread yet to start runs.
    pub fn shows_run_context(&self) -> bool {
        matches!(self.shows, Shows::RunOn { .. })
    }

    /// The agents whose models the chooser offers.
    pub fn agents(&self) -> &[String] {
        &self.agents
    }

    /// Takes `models` as what the agent named `agent` lists, if the chooser offers its models.
    pub fn listed(&mut self, app: &App, agent: &str, models: ModelList) {
        if self.agents.iter().any(|offered| offered == agent) {
            self.models.insert(agent.to_owned(), models);
            if let Some((agent, model)) = self.current().filter(|_| !self.placed) {
                let listed = self.listed_models(&agent).iter().find(|listed| listed.id == model.id).cloned();
                let reasoning = self.effort.then(|| self.reasoning()).flatten();
                if let Some(choice) = reasoning.or_else(|| Some(Choice::Model(agent, listed?))) {
                    (self.cursor, self.placed) = (Some(choice), true);
                }
            }
            self.draw(app);
        }
    }

    /// Acts on `key`, and says what the user chose by it, if anything.
    pub fn key(&mut self, app: &App, key: &KeyEvent, back: bool) -> Option<Chose> {
        let choices = self.choices(app);
        let at = choices.iter().position(|choice| Some(choice) == self.cursor.as_ref());
        let by: isize = match () {
            () if key.matches("escape") || back => return Some(Chose::Back),
            () if key.matches("up") => -1,
            () if key.matches("down") => 1,
            () if key.matches("enter") => {
                let chose = self.take(&choices[at?]);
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

    /// Puts the cursor on `row`, if it is one of the choices drawn, as a click on it does, which then does what enter
    /// does there.
    pub fn point(&mut self, app: &App, row: Clicked) -> Option<Pointed> {
        let choice = self.window.pointed(row).and_then(|at| self.choices(app).into_iter().nth(at))?;
        (self.cursor, self.placed) = (Some(choice), true);
        Some(Pointed::enter())
    }

    /// Takes `choice`, and says what that comes to.
    fn take(&mut self, choice: &Choice) -> Option<Chose> {
        let current = self.current();
        match choice {
            // As T3 Code does, another model brings the options last chosen with it, and the same one keeps its own.
            Choice::Model(agent, model)
                if current.as_ref().is_some_and(|(of, on)| of == agent && on.id == model.id) =>
            {
                self.selection.model = Some(model.clone());
            }
            Choice::Model(agent, model) => {
                let remembered = self.remembered.get(agent).map(|remembered| remembered.options_of(&model.id));
                self.selection.options = if self.defaults() { Options::new() } else { remembered.unwrap_or_default() };
                (self.agent, self.selection.model) = (Some(agent.clone()), Some(model.clone()));
            }
            Choice::Value(option, value) => {
                // An option is the model's, so choosing one chooses the model it is shown beside.
                self.selection.model = current.map(|(_, model)| model);
                self.selection.options.insert(option.clone(), value.clone());
            }
            Choice::Mode(mode) => match &mut self.shows {
                Shows::Defaults { own, .. } => *own = Some(*mode),
                _ => self.selection.mode = *mode,
            },
            Choice::Plan => self.selection.plan = !self.selection.plan,
            Choice::NoModel => (self.agent, self.selection) = (None, Selection::default()),
            Choice::NoMode => {
                let Shows::Defaults { own, .. } = &mut self.shows else { return None };
                *own = None;
            }
            Choice::Machine(machine) => return Some(Chose::Machine(*machine)),
            Choice::Worktree(worktree) => return Some(Chose::Worktree(*worktree)),
        }
        let Shows::Defaults { own, .. } = &self.shows else {
            let (agent, selection) = (self.agent.clone()?, self.selection.clone());
            if let (Choice::Model(..), Some(level)) = (choice, self.reasoning()) {
                self.cursor = Some(level);
                return Some(Chose::Picked { agent, selection });
            }
            let part = match choice {
                Choice::Mode(_) => Part::Mode,
                Choice::Plan => Part::Plan,
                _ => Part::Model,
            };
            return Some(Chose::Took { agent, selection, part });
        };
        let model = self.agent.clone().zip(self.selection.model.clone());
        let model = model.map(|(agent, model)| DefaultModel { agent, model, options: self.selection.options.clone() });
        Some(Chose::Defaults(Defaults { model, mode: *own }))
    }

    /// The agent and model what is chosen runs on: the model chosen, or else, for a thread, the model its program
    /// says it runs on, or else the one its agent runs on where none is chosen, as the agent lists them.
    fn current(&self) -> Option<(String, Model)> {
        let agent = self.agent.clone()?;
        if let Some(model) = &self.selection.model {
            return Some((agent, model.clone()));
        }
        let Some(ModelList::Listed { models, default, .. }) = self.models.get(&agent) else { return None };
        let id = |id: Option<&String>| models.iter().find(|model| Some(&model.id) == id).cloned();
        let model = (!self.defaults()).then(|| id(self.reported.as_ref()).or_else(|| id(default.as_ref())));
        Some((agent, model.flatten()?))
    }

    /// Whether the chooser sets a project's defaults.
    fn defaults(&self) -> bool {
        matches!(self.shows, Shows::Defaults { .. })
    }

    /// The models the agent named `agent` lists.
    fn listed_models(&self, agent: &str) -> &[Model] {
        match self.models.get(agent) {
            Some(ModelList::Listed { models, .. }) => models,
            _ => &[],
        }
    }

    /// The options offered beside the model what is chosen runs on, as listed with it.
    fn offered(&self) -> &[ModelOption] {
        let Some((agent, model)) = self.current() else { return &[] };
        match self.models.get(&agent) {
            Some(ModelList::Listed { options, .. }) => options.get(&model.id).map_or(&[], Vec::as_slice),
            _ => &[],
        }
    }

    /// How hard the model in use reasons, as chosen, or else its first level, as T3 Code focuses them, which its
    /// provider lists first among its options, if it offers it.
    fn reasoning(&self) -> Option<Choice> {
        let option = self.offered().first()?;
        let values: Vec<Choice> =
            option.values.iter().map(|value| Choice::Value(option.id.clone(), value.clone())).collect();
        values.iter().find(|choice| self.chosen(choice)).or(values.first()).cloned()
    }

    /// The chooser's lines, what it says in place of an agent's models wrapped to `inside` columns.
    fn lines(&self, app: &App, inside: usize) -> Vec<Line> {
        let mut lines = Vec::new();
        let modes = |choice: fn(RuntimeMode) -> Choice| RuntimeMode::ALL.map(move |mode| Line::Choice(choice(mode)));
        let heading = || Line::Heading("Permission mode".to_owned());
        match &self.shows {
            Shows::Model => self.model_lines(app, inside, &mut lines),
            Shows::Mode => {
                lines.push(heading());
                lines.extend(modes(Choice::Mode));
                lines.extend([Line::Heading(PLAN.to_owned()), Line::Choice(Choice::Plan)]);
            }
            Shows::Defaults { .. } => {
                self.model_lines(app, inside, &mut lines);
                lines.extend([heading(), Line::Choice(Choice::NoMode)]);
                lines.extend(modes(Choice::Mode));
            }
            Shows::RunOn { machines, worktree, .. } => {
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

    /// Puts the lines of the model's options and the models into `lines`, what is said in place of an agent's models
    /// wrapped to `inside` columns.
    fn model_lines(&self, app: &App, inside: usize, lines: &mut Vec<Line>) {
        // The model's options come before the models, which may be many, so that they show as the chooser opens.
        for option in self.offered() {
            lines.push(Line::Heading(one_line(app, &option.label)));
            lines.extend(
                option.values.iter().map(|value| Line::Choice(Choice::Value(option.id.clone(), value.clone()))),
            );
        }
        lines.push(Line::Heading("Model".to_owned()));
        if self.defaults() {
            lines.push(Line::Choice(Choice::NoModel));
        }
        let several = self.agents.len() > 1;
        for agent in &self.agents {
            let said = match self.models.get(agent) {
                None => Some("Asking the agent which models it offers.".to_owned()),
                Some(ModelList::Unavailable { reason }) => Some(shown_reason(app, reason)),
                Some(ModelList::Listed { models, .. }) => models.is_empty().then(|| "The agent lists none.".to_owned()),
            };
            if several {
                let name = self.names.get(agent).unwrap_or(agent);
                lines.push(Line::Heading(format!("  {}", one_line(app, name))));
            }
            lines.extend(said.iter().flat_map(|said| wrapped(app, said, inside)).map(Line::Said));
            let models = self.listed_models(agent).iter();
            lines.extend(models.map(|model| Line::Choice(Choice::Model(agent.clone(), model.clone()))));
        }
    }

    /// The choices, in the order of the chooser's lines.
    fn choices(&self, app: &App) -> Vec<Choice> {
        // How the chooser's words wrap changes none of its choices.
        let lines = self.lines(app, usize::MAX);
        lines.into_iter().filter_map(|line| if let Line::Choice(choice) = line { Some(choice) } else { None }).collect()
    }

    /// Whether `choice` is what is chosen.
    fn chosen(&self, choice: &Choice) -> bool {
        match choice {
            Choice::Model(agent, model) => self.current().is_some_and(|(of, on)| of == *agent && on.id == model.id),
            // An option with no value chosen holds its default.
            Choice::Value(option, value) => match self.selection.options.get(option) {
                Some(chosen) => chosen.id == value.id,
                None => value.default,
            },
            Choice::Mode(mode) => match &self.shows {
                Shows::Defaults { own, .. } => *own == Some(*mode),
                _ => self.selection.mode == *mode,
            },
            Choice::Plan => self.selection.plan,
            Choice::NoModel => self.agent.is_none(),
            Choice::NoMode => matches!(self.shows, Shows::Defaults { own: None, .. }),
            Choice::Machine(machine) => matches!(self.shows, Shows::RunOn { on, .. } if on == *machine),
            Choice::Worktree(chosen) => {
                matches!(self.shows, Shows::RunOn { worktree: Some(worktree), .. } if worktree == *chosen)
            }
        }
    }

    /// What `choice` is called, and what it does.
    fn named(&self, app: &App, choice: &Choice) -> (String, String) {
        match choice {
            Choice::Model(_, model) => (one_line(app, &model.name), one_line(app, &model.description)),
            Choice::Value(_, value) => (one_line(app, &value.label), one_line(app, &value.description)),
            Choice::Mode(mode) => (mode_name(*mode).to_owned(), mode_description(*mode).to_owned()),
            Choice::Plan => (PLAN.to_owned(), PLAN_DESCRIPTION.to_owned()),
            Choice::NoModel => (UNSET.to_owned(), "Start on the agent and model last used.".to_owned()),
            Choice::NoMode => {
                let all = match self.shows {
                    Shows::Defaults { all, .. } => all,
                    _ => RuntimeMode::default(),
                };
                (UNSET.to_owned(), format!("Start in {}, as every project does.", mode_name(all)))
            }
            Choice::Machine(machine) => {
                let Shows::RunOn { machines, .. } = &self.shows else { return Default::default() };
                let name = machines.iter().find(|(listed, _)| listed == machine).map(|(_, name)| name.as_str());
                (one_line(app, name.unwrap_or_default()), String::new())
            }
            Choice::Worktree(false) => (CURRENT_CHECKOUT.to_owned(), "Work in the folder as it is.".to_owned()),
            Choice::Worktree(true) => {
                (NEW_WORKTREE.to_owned(), "Start on a new branch, in a worktree of its own.".to_owned())
            }
        }
    }

    /// Draws the chooser as it stands, from the line that keeps the cursor in view.
    pub fn draw(&mut self, app: &App) {
        let theme = app.theme();
        dialog::dress(app, &self.title, None, &self.keys);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let title = match &self.shows {
            Shows::Model => "Model".to_owned(),
            Shows::Mode => "Permissions".to_owned(),
            Shows::Defaults { title, .. } => format!("New threads in {}", one_line(app, title)),
            Shows::RunOn { .. } => "Run context".to_owned(),
        };
        self.title.set_text(cut_end(app, &title, inside));
        self.keys.set_text(self.named.row(app, KEYS.to_vec(), usize::from(width)));
        let lines: Vec<Drawn> = self
            .lines(app, inside)
            .into_iter()
            .map(|line| match line {
                Line::Heading(heading) => Drawn::Heading(heading),
                Line::Said(said) => Drawn::Said(said),
                Line::Choice(choice) => {
                    let (name, description) = self.named(app, &choice);
                    let on_cursor = Some(&choice) == self.cursor.as_ref();
                    Drawn::Choice { name, description, chosen: self.chosen(&choice), on_cursor }
                }
            })
            .collect();
        let room = usize::from(height).saturating_sub(1 + self.named.rows());
        draw_choices(app, &self.rows, &lines, &self.window, room, inside, &theme);
    }
}

/// A line of a list of choices, as [`draw_choices`] draws it.
#[derive(Clone)]
pub(crate) enum Drawn {
    Heading(String),
    Said(String),
    Choice { name: String, description: String, chosen: bool, on_cursor: bool },
}

/// Draws `room` of `lines` into `rows`, within `inside` columns, those `window` gives, which keep the line under the
/// cursor in view, with what is said directly above it, and a row apart from the section before. A click on a choice
/// acts with the mark on it, which `window` has as its number among the choices.
pub(crate) fn draw_choices(
    app: &App,
    rows: &View,
    lines: &[Drawn],
    window: &Window<usize>,
    room: usize,
    inside: usize,
    theme: &Theme,
) {
    let apart = |(at, line): (usize, &Drawn)| {
        let heading = at > 0 && matches!(line, Drawn::Heading(_));
        heading.then(|| Drawn::Said(String::new())).into_iter().chain([line.clone()])
    };
    let lines: Vec<Drawn> = lines.iter().enumerate().flat_map(apart).collect();
    let choice = |line: &Drawn| matches!(line, Drawn::Choice { .. });
    let mark = lines.iter().position(|line| matches!(line, Drawn::Choice { on_cursor: true, .. })).map(|at| {
        // What is said directly above the choice, its section's headings among it, comes into view with it.
        let said = lines[..at].iter().rev().take_while(|line| !choice(line)).count();
        (lines[..at].iter().filter(|line| choice(line)).count(), at - said..at + 1)
    });
    let shown = window.show(lines.len(), room, mark);
    // The names line up, as wide as the widest, so that their descriptions do too.
    let widest = lines.iter().filter_map(|line| match line {
        Drawn::Choice { name, .. } => Some(columns(app, name)),
        _ => None,
    });
    let widest = widest.max().unwrap_or(0).min(inside.saturating_sub(MARKS));
    let mut number = lines[..shown.start].iter().filter(|line| choice(line)).count();
    rows.clear();
    for line in &lines[shown] {
        let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
        match line {
            Drawn::Heading(heading) => {
                view.add(&Text::new(app, heading.as_str()).bold().wrap(WrapMode::None));
            }
            Drawn::Said(said) => {
                view.add(&Text::new(app, said.as_str()).fg(theme.muted).wrap(WrapMode::None));
            }
            Drawn::Choice { name, description, chosen, on_cursor } => {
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
    use crate::screen::Start;
    use crate::testing::*;
    use lithium_protocol::{
        Account, ClientMessage, DaemonMessage, ItemId, Limits, Options, Project, Setting, Settings, Thread, ThreadEvent,
    };
    use opentui::testing::TestApp;

    fn model(id: &str) -> Model {
        Model { id: id.to_owned(), name: id.to_owned(), description: "The same reply.".to_owned() }
    }

    /// What `frame` says the thread runs on: the footer of its message box, the row over the box's last, and the strip
    /// under the box, its first row that is not empty, where a new thread has one.
    fn runs_on(frame: &str) -> String {
        let rows: Vec<&str> = frame.lines().collect();
        let Some(last) = rows.iter().rposition(|row| row.contains('┃')) else { return String::new() };
        let footer = last.checked_sub(1).map_or("", |footer| rows[footer]);
        let strip = rows[last + 1..].iter().find(|row| !row.trim().is_empty()).copied().unwrap_or_default();
        format!("{} {}", footer.replace('┃', "").trim(), strip.trim())
    }

    /// The reasoning the test agent offers beside its first model, at `effort`.
    fn reasoning(effort: &str, default: bool) -> OptionValue {
        OptionValue { id: effort.to_lowercase(), label: effort.to_owned(), description: String::new(), default }
    }

    /// What the test agent lists: two models, the first with its reasoning, and `default` as the one it runs on
    /// where none is chosen.
    fn listed(default: Option<&str>) -> ModelList {
        let values = vec![reasoning("Default", true), reasoning("High", false)];
        let effort = ModelOption { id: "effort".to_owned(), label: "Reasoning".to_owned(), values };
        let options = BTreeMap::from([("first".to_owned(), vec![effort])]);
        let default = default.map(str::to_owned);
        ModelList::Listed { models: vec![model("first"), model("second")], options, default, resolved: BTreeMap::new() }
    }

    /// Has the model picker choose what is named `named`, among the models the test agent lists and the options of
    /// the first.
    fn choose_model(app: &TestApp, named: &str) {
        app.press("alt+m");
        app.proxy().send(DaemonMessage::Models { agent: "test".to_owned(), models: listed(None) }).unwrap();
        choose_shown(app, named);
    }

    /// Has the permissions choose the mode `mode`.
    fn choose_mode(app: &TestApp, mode: RuntimeMode) {
        app.press("alt+a");
        choose_shown(app, mode_name(mode));
    }

    /// Has the chooser shown choose the first line that has `named` above the cursor, or else below it.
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

    /// The list of a daemon whose agents are `agents`, each the agent of an account of its name, all of which take the
    /// user's choice, with the project of `folder` holding `defaults`.
    fn list(agents: &[&str], folder: &str, defaults: Defaults) -> DaemonMessage {
        let agents: Vec<String> = agents.iter().map(|agent| (*agent).to_owned()).collect();
        let account = |agent: &String| Account {
            id: agent.clone(),
            provider: agent.clone(),
            name: agent.clone(),
            variables: Vec::new(),
            arguments: None,
            sign_in: None,
            limits: Limits::NoSource,
        };
        let projects = vec![Project { defaults, ..project(folder) }];
        let (remembered, threads) = (BTreeMap::new(), Vec::new());
        DaemonMessage::List {
            agents: agents.clone(),
            choosing: agents.clone(),
            accounts: agents.iter().map(account).collect(),
            remembered,
            projects,
            threads,
        }
    }

    /// The agent each new thread was asked to start on, and what each message sent was to run on, in order.
    fn started(sent: &[ClientMessage]) -> (Vec<Option<String>>, Vec<Option<Selection>>) {
        let agents = sent.iter().filter_map(|sent| match sent {
            ClientMessage::Start { agent, .. } => Some(agent.clone()),
            _ => None,
        });
        (agents.collect(), carried(sent))
    }

    /// Sends `text` from the new thread shown, and has the daemon start it as the thread [`THREAD`] on `agent`.
    fn start_on(app: &TestApp, text: &str, agent: &str) {
        app.type_text(text);
        app.press("enter");
        let thread = Thread { selection: Some(Selection::default()), ..Thread::new(THREAD, agent, PROJECT) };
        app.proxy().send(DaemonMessage::Opened { thread }).unwrap();
        settled(app);
    }

    /// What each message `sent` was sent to run on, in order.
    fn carried(sent: &[ClientMessage]) -> Vec<Option<Selection>> {
        let carried = |sent: &ClientMessage| match sent {
            ClientMessage::Send { selection, .. } => Some(selection.clone()),
            _ => None,
        };
        sent.iter().filter_map(carried).collect()
    }

    /// A choice made here goes with the messages sent until the daemon takes one, and then what the thread holds is
    /// what the box says and what a message runs on, as another interface may have chosen otherwise since.
    #[test]
    fn once_the_daemon_takes_a_choice_the_row_and_the_next_message_follow_what_it_holds() {
        let full = Selection::default();
        let (app, sent) = showing(80, 20, Thread { selection: Some(full.clone()), ..earlier() });
        let supervised = Selection { mode: RuntimeMode::ApprovalRequired, ..Selection::default() };
        choose_mode(&app, supervised.mode);
        app.type_text("First");
        app.press("enter");
        settled(&app);
        let Some(ClientMessage::Send { send_id, .. }) = sent.borrow().last().cloned() else { panic!("not sent") };
        let (item, selection) = (ItemId(2), Some(supervised.clone()));
        for taken in [
            ThreadEvent::MessageWaiting {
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

    /// A choice made before a new thread's first message shows by the message box at once, with no question
    /// before any mode, and the first message carries it, as any later one carries the choice in force.
    #[test]
    fn a_choice_made_before_a_new_threads_first_message_shows_in_the_row_and_goes_with_it() {
        let (app, sent) = starting(80, 20, Start::New { agent: None, folder: "/home/someone".to_owned() });
        let agents = vec!["test".to_owned()];
        app.proxy()
            .send(DaemonMessage::List {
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
        app.proxy().send(DaemonMessage::Opened { thread }).unwrap();
        settled(&app);

        assert!(row.contains(mode_name(RuntimeMode::ApprovalRequired)), "{row}");
        let supervised = Selection { mode: RuntimeMode::ApprovalRequired, ..Selection::default() };
        assert_eq!(carried(&sent.borrow()), [Some(supervised)]);
    }

    /// A new thread starts on what the daemon remembers of the user's choices on its agent, in Full access, and says
    /// so by the message box; the chooser offers the options of the model chosen, and the first message carries
    /// what was chosen.
    #[test]
    fn a_new_thread_starts_on_what_is_remembered_and_its_first_message_carries_the_options_chosen() {
        let (app, sent) = starting(100, 20, Start::New { agent: None, folder: "/home/someone".to_owned() });
        let (agents, threads) = (vec!["test".to_owned()], Vec::new());
        let remembered = Remembered { model: Some(model("first")), options: BTreeMap::new() };
        let remembered = BTreeMap::from([("test".to_owned(), remembered)]);
        app.proxy()
            .send(DaemonMessage::List {
                agents: agents.clone(),
                choosing: agents,
                accounts: Vec::new(),
                remembered,
                projects: Vec::new(),
                threads,
            })
            .unwrap();
        let before = runs_on(&settled(&app));

        choose_model(&app, "High");
        let row = runs_on(&settled(&app));
        app.type_text("Think hard");
        app.press("enter");
        let thread = Thread { selection: Some(Selection::default()), ..Thread::new(THREAD, "test", "/home/someone") };
        app.proxy().send(DaemonMessage::Opened { thread }).unwrap();
        settled(&app);

        assert!(before.contains("first") && before.contains(mode_name(RuntimeMode::FullAccess)), "{before}");
        assert!(row.contains("first · High"), "{row}");
        let options = Options::from([("effort".to_owned(), reasoning("High", false))]);
        let chosen = Selection { model: Some(model("first")), options, ..Selection::default() };
        assert_eq!(carried(&sent.borrow()), [Some(chosen)]);
    }

    /// The chooser opens on what the thread runs on: where nothing is chosen, the model its agent lists as the one it
    /// runs on then, marked, with that model's options; and once the thread has started it offers only its own
    /// agent's models, as T3 Code locks the provider.
    #[test]
    fn the_chooser_opens_on_the_model_the_thread_runs_on_with_its_options_and_only_its_own_agents_models() {
        let (app, sent) = showing(100, 24, Thread { selection: Some(Selection::default()), ..earlier() });
        app.proxy().send(list(&["test", "other"], PROJECT, Defaults::default())).unwrap();
        settled(&app);
        sent.borrow_mut().clear();

        app.press("alt+m");
        app.proxy().send(DaemonMessage::Models { agent: "test".to_owned(), models: listed(Some("first")) }).unwrap();
        let frame = settled(&app);

        assert!(frame.lines().any(|line| line.contains("● first")), "{frame}");
        assert!(frame.contains("Reasoning") && frame.contains("● Default"), "{frame}");
        let asked: Vec<_> =
            sent.borrow().iter().filter(|sent| matches!(sent, ClientMessage::Models { .. })).cloned().collect();
        assert_eq!(asked, [ClientMessage::Models { agent: "test".to_owned() }]);
    }

    /// A new thread starts on its project's own default model and mode, which go before the agent last used and the
    /// mode for new threads, as T3 Code's project overrides do.
    #[test]
    fn a_new_thread_starts_on_its_projects_own_default_model_and_mode() {
        let (app, sent) = starting(100, 20, Start::New { agent: None, folder: PROJECT.to_owned() });
        let own = DefaultModel { agent: "other".to_owned(), model: model("third"), options: Options::new() };
        let defaults = Defaults { model: Some(own), mode: Some(RuntimeMode::ApprovalRequired) };
        app.proxy().send(list(&["test", "other"], PROJECT, defaults)).unwrap();
        let last = Some("test".to_owned());
        app.proxy().send(DaemonMessage::NewThreads { mode: RuntimeMode::Auto, agent: last }).unwrap();
        settled(&app);

        start_on(&app, "Go", "other");

        let supervised =
            Selection { model: Some(model("third")), mode: RuntimeMode::ApprovalRequired, ..Selection::default() };
        assert_eq!(started(&sent.borrow()), (vec![Some("other".to_owned())], vec![Some(supervised)]));
    }

    /// Until a new thread starts, the chooser offers every agent's models, as T3 Code's picker offers every provider,
    /// and choosing one starts the thread on its agent; otherwise it starts on the agent last used, in the mode for
    /// new threads.
    #[test]
    fn a_new_thread_offers_every_agent_and_starts_on_the_one_chosen_or_else_the_one_last_used() {
        let mut runs = Vec::new();
        for chooses in [false, true] {
            let (app, sent) = starting(100, 30, Start::New { agent: None, folder: PROJECT.to_owned() });
            app.proxy().send(list(&["test", "other"], PROJECT, Defaults::default())).unwrap();
            let last = Some("other".to_owned());
            app.proxy().send(DaemonMessage::NewThreads { mode: RuntimeMode::Auto, agent: last }).unwrap();
            settled(&app);
            if chooses {
                app.press("alt+m");
                let (options, resolved) = (BTreeMap::new(), BTreeMap::new());
                let third = ModelList::Listed { models: vec![model("third")], options, default: None, resolved };
                for (agent, models) in [("test", listed(None)), ("other", third)] {
                    app.proxy().send(DaemonMessage::Models { agent: agent.to_owned(), models }).unwrap();
                }
                let frame = settled(&app);
                assert!(frame.contains("  test") && frame.contains("  other"), "{frame}");
                choose_shown(&app, "second");
            }
            start_on(&app, "Go", if chooses { "test" } else { "other" });
            runs.push(started(&sent.borrow()));
        }

        let auto = |model: Option<Model>| Some(Selection { model, mode: RuntimeMode::Auto, ..Selection::default() });
        assert_eq!(runs[0], (vec![Some("other".to_owned())], vec![auto(None)]));
        assert_eq!(runs[1], (vec![Some("test".to_owned())], vec![auto(Some(model("second")))]));
    }

    /// A thread whose agent takes no choice yet says what its program reports it runs on, and no mode of Lithium's,
    /// and has neither picker.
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
        app.press("alt+a");
        let frame = settled(&app);

        assert!(runs_on(&frame).contains("gpt-5"), "{frame}");
        assert!(!frame.contains("Full access") && !frame.contains("alt+m") && !frame.contains("alt+a"), "{frame}");
        assert!(sent.borrow().is_empty(), "{:?}", sent.borrow());
    }
}
