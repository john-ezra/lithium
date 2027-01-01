//! The form a new scheduled task is made in: its fields, in their order, what each offers and refuses, and what its
//! keys do. The text the user types is held by a field of each app's own and read here as [`Typed`] when it is saved.

use super::WHEN_FORMAT;
use crate::daemons::WORKFLOW;
use crate::data::{NewSchedule, Project, ProjectId, Schedule};
use crate::keys::{Hint, Press};
use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use lithium_protocol::{Model, ModelList, ScheduledTask, WORKFLOW_AGENT};

/// What a task can be made of on its machine, as its daemon last listed both.
#[derive(Clone, Debug, Default)]
pub struct Offered {
    /// In the list's order.
    pub projects: Vec<Project>,
    /// Of every project.
    pub workflows: Vec<Model>,
}

impl Offered {
    /// `workflows` is what [`WORKFLOW_AGENT`] lists on the machine, once it has.
    pub fn new(projects: Vec<Project>, workflows: Option<ModelList>) -> Self {
        let workflows = match workflows {
            Some(ModelList::Listed { models, .. }) => models,
            _ => Vec::new(),
        };
        Self { projects, workflows }
    }

    fn workflows_of(&self, project: ProjectId) -> impl Iterator<Item = &Model> {
        self.workflows.iter().filter(move |workflow| workflow.project == Some(project))
    }

    /// The name of the workflow the task runs, where it runs one.
    pub(super) fn workflow_of(&self, task: &ScheduledTask) -> Option<&str> {
        let id = task.selection.as_ref().filter(|_| task.agent == WORKFLOW_AGENT)?.model.as_ref()?;
        Some(self.workflows_of(task.project).find(|workflow| workflow.id == *id).map_or(WORKFLOW, |of| &of.name))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Prompt,
    Name,
    Project,
    /// An agent, or one of the project's workflows.
    Runs,
    Workspace,
    Repeats,
    Time,
    Days,
    When,
    Every,
}

/// Each field once, in the order drawn, whatever the schedule shows of them.
pub const ALL_FIELDS: [Field; 10] = [
    Field::Prompt,
    Field::Name,
    Field::Project,
    Field::Runs,
    Field::Workspace,
    Field::Repeats,
    Field::Time,
    Field::Days,
    Field::When,
    Field::Every,
];

/// Indexed from Sunday.
pub const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

const TEXT_KEYS: &[Hint] = &[Hint::control("enter", "save"), Hint::own("↑↓", "field"), Hint::control("esc", "cancel")];
const CHOICE_KEYS: &[Hint] = &[
    Hint::control("enter", "save"),
    Hint::own("←→", "change"),
    Hint::own("↑↓", "field"),
    Hint::control("esc", "cancel"),
];
const DAY_KEYS: &[Hint] = &[
    Hint::control("enter", "save"),
    Hint::own("←→", "day"),
    Hint::own("space", "on or off"),
    Hint::own("↑↓", "field"),
    Hint::control("esc", "cancel"),
];

impl Field {
    pub fn label(self) -> &'static str {
        match self {
            Field::Prompt => "Prompt",
            Field::Name => "Name",
            Field::Project => "Project",
            Field::Runs => "Runs",
            Field::Workspace => "Workspace",
            Field::Repeats => "Schedule",
            Field::Time => "Time",
            Field::Days => "Days",
            Field::When => "When",
            Field::Every => "Every",
        }
    }

    /// Whether the user types its value, in a field of the app's own, rather than choosing it here.
    pub fn typed(self) -> bool {
        matches!(self, Field::Prompt | Field::Name | Field::Time | Field::When | Field::Every)
    }

    /// Whether its value is one of a few, which the left and right keys turn through.
    pub fn turns(self) -> bool {
        matches!(self, Field::Project | Field::Runs | Field::Workspace | Field::Repeats)
    }

    /// Said under the form while the field is chosen.
    pub fn hint(self) -> &'static str {
        match self {
            Field::Name => "Optional: the prompt's first line if left empty.",
            Field::Runs => "A workflow takes the prompt as its task.",
            Field::When => "As 2026-11-28 14:30, in the daemon's time zone.",
            Field::Time => "As 09:30, in the daemon's time zone.",
            Field::Days => "The days shown bright are on; with none on, it runs every day.",
            _ => "",
        }
    }

    /// What the keys do while it is chosen.
    pub fn keys(self) -> &'static [Hint] {
        match self {
            Field::Project | Field::Runs | Field::Workspace | Field::Repeats => CHOICE_KEYS,
            Field::Days => DAY_KEYS,
            _ => TEXT_KEYS,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repeats {
    AtTime,
    Once,
    Interval,
}

/// What is typed in the form's text fields, as the app's fields hold it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Typed {
    pub prompt: String,
    pub name: String,
    pub time: String,
    pub when: String,
    pub every: String,
}

/// What a key did in the form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormKey {
    /// The form is put away unsaved.
    Cancel,
    /// The task is to be saved, as [`Form::drafted`] makes it of what is typed.
    Save,
    /// It moved or changed something in the form.
    Took,
}

/// A new task being made, and the answer it waits on once sent, known by the ticket `T` it was sent under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Form<T> {
    field: Field,
    /// By id, since the list reorders as its projects are worked in.
    project: ProjectId,
    /// By id, and `None` for an agent.
    workflow: Option<String>,
    worktree: bool,
    repeats: Repeats,
    /// Indexed from Sunday.
    days: [bool; 7],
    day: usize,
    sent: Option<T>,
}

impl<T: Copy + PartialEq> Form<T> {
    /// A form in `here`, the project of the page shown, where it is among those `offered`, and else in the first, with what
    /// its text fields start with: a time of nine in the morning, fifteen minutes apart, or once an hour from `now`,
    /// in milliseconds since the Unix epoch, on the daemon's clock in `zone`. `None` with no project to make it in.
    pub fn begin(offered: &Offered, here: Option<ProjectId>, now: u64, zone: &TimeZone) -> Option<(Self, Typed)> {
        let projects = &offered.projects;
        let first = projects.first()?;
        let project = here.filter(|here| projects.iter().any(|project| project.id == *here)).unwrap_or(first.id);
        let days = [false, true, true, true, true, true, false];
        let (field, workflow, repeats) = (Field::Prompt, None, Repeats::AtTime);
        let form = Form { field, project, workflow, worktree: true, repeats, days, day: 1, sent: None };
        let in_an_hour = i64::try_from(now / 60_000 * 60_000 + 3_600_000).unwrap_or(0);
        let in_an_hour = Timestamp::from_millisecond(in_an_hour).unwrap_or(Timestamp::UNIX_EPOCH);
        let when = in_an_hour.to_zoned_datetime(zone.clone()).strftime(WHEN_FORMAT).to_string();
        let typed = Typed { time: "09:00".to_owned(), every: "15".to_owned(), when, ..Typed::default() };
        Some((form, typed))
    }

    pub fn field(&self) -> Field {
        self.field
    }

    /// The fields shown, in order: those of the schedule chosen, and what it runs only where there is a choice of that.
    pub fn fields(&self, offered: &Offered) -> Vec<Field> {
        let chooses = self.workflow.is_some() || offered.workflows_of(self.project).next().is_some();
        let when: &[Field] = match self.repeats {
            Repeats::AtTime => &[Field::Time, Field::Days],
            Repeats::Once => &[Field::When],
            Repeats::Interval => &[Field::Every],
        };
        [Field::Prompt, Field::Name, Field::Project]
            .into_iter()
            .chain(chooses.then_some(Field::Runs))
            .chain([Field::Workspace, Field::Repeats])
            .chain(when.iter().copied())
            .collect()
    }

    /// Whether it waits on the answer to its saving, during which no key changes it.
    pub fn waits(&self) -> bool {
        self.sent.is_some()
    }

    pub fn sent_as(&self) -> Option<T> {
        self.sent
    }

    pub(super) fn send(&mut self, ticket: Option<T>) {
        self.sent = ticket;
    }

    pub fn day_on(&self, day: usize) -> bool {
        self.days.get(day).copied().unwrap_or(false)
    }

    /// The day the left and right keys are on, among the days.
    pub fn day(&self) -> usize {
        self.day
    }

    /// Whether the press goes on to the text field chosen, as a character typed there does.
    pub fn passes(&self, press: &Press) -> bool {
        let ours = ["enter", "escape", "up", "down", "tab", "shift+tab"];
        self.field.typed() && self.sent.is_none() && !ours.iter().any(|ours| press.matches(ours))
    }

    /// What the press does, `None` where nothing.
    pub fn key(&mut self, press: &Press, offered: &Offered) -> Option<FormKey> {
        if self.sent.is_some() {
            return None;
        }
        let fields = self.fields(offered);
        let at = fields.iter().position(|field| *field == self.field).unwrap_or(0);
        match () {
            () if press.matches("escape") => return Some(FormKey::Cancel),
            () if press.matches("enter") => return Some(FormKey::Save),
            () if press.matches("up") || press.matches("shift+tab") => self.field = fields[at.saturating_sub(1)],
            () if press.matches("down") || press.matches("tab") => {
                self.field = fields[(at + 1).min(fields.len() - 1)];
            }
            () if press.matches("left") => self.turn(-1, offered),
            () if press.matches("right") => self.turn(1, offered),
            () if press.matches("space") && self.field == Field::Days => self.toggle_day(),
            () => return None,
        }
        Some(FormKey::Took)
    }

    /// The value of the field chosen turns `by` places, where it is one of a few: the days move the day chosen.
    pub fn turn(&mut self, by: isize, offered: &Offered) {
        if self.sent.is_some() {
            return;
        }
        match self.field {
            Field::Project if !offered.projects.is_empty() => {
                let projects = &offered.projects;
                let at = projects.iter().position(|project| project.id == self.project);
                let at = at.map_or(0, |at| (at as isize + by).rem_euclid(projects.len() as isize) as usize);
                let project = projects[at].id;
                if project != self.project {
                    (self.project, self.workflow) = (project, None);
                }
            }
            Field::Runs => {
                let ids = offered.workflows_of(self.project).map(|workflow| Some(workflow.id.clone()));
                let all: Vec<Option<String>> = std::iter::once(None).chain(ids).collect();
                let at = all.iter().position(|id| *id == self.workflow).unwrap_or(0);
                self.workflow = all[(at as isize + by).rem_euclid(all.len() as isize) as usize].clone();
            }
            Field::Workspace => self.worktree = !self.worktree,
            Field::Repeats => {
                let all = [Repeats::AtTime, Repeats::Once, Repeats::Interval];
                let at = all.iter().position(|repeats| *repeats == self.repeats).unwrap_or(0);
                self.repeats = all[(at as isize + by).rem_euclid(3) as usize];
            }
            Field::Days => self.day = (self.day as isize + by).rem_euclid(7) as usize,
            _ => {}
        }
    }

    /// The day chosen goes on or off.
    pub fn toggle_day(&mut self) {
        if self.sent.is_none() && self.field == Field::Days {
            self.days[self.day] = !self.days[self.day];
        }
    }

    /// The field is chosen, as a pointer chooses it. Whether it could be, which it cannot while the form waits.
    pub fn choose(&mut self, field: Field) -> bool {
        if self.sent.is_none() {
            self.field = field;
        }
        self.sent.is_none()
    }

    /// The day is chosen among the days, as a pointer chooses it. Whether it could be.
    pub fn choose_day(&mut self, day: usize) -> bool {
        if self.sent.is_some() || day >= WEEKDAYS.len() {
            return false;
        }
        (self.field, self.day) = (Field::Days, day);
        true
    }

    /// The words of a field whose value is chosen here, `None` for one typed. `one_line` sets a project's name.
    pub fn value(&self, field: Field, offered: &Offered, one_line: impl Fn(&str) -> String) -> Option<String> {
        let value = match field {
            Field::Project => {
                let project = offered.projects.iter().find(|project| project.id == self.project);
                one_line(project.map_or("No project", |project| &project.title))
            }
            Field::Runs => match &self.workflow {
                None => "An agent".to_owned(),
                Some(id) => {
                    let workflow = offered.workflows_of(self.project).find(|workflow| workflow.id == *id);
                    one_line(workflow.map_or("Removed workflow", |workflow| &workflow.name))
                }
            },
            Field::Workspace if self.worktree => "Create a new worktree".to_owned(),
            Field::Workspace => "Use the project checkout".to_owned(),
            Field::Repeats => match self.repeats {
                Repeats::AtTime => "At a time",
                Repeats::Once => "Once",
                Repeats::Interval => "Every interval",
            }
            .to_owned(),
            _ => return None,
        };
        Some(value)
    }

    /// The task as typed, or why it cannot be, in words for the user. A time typed is read on the daemon's clock, in
    /// `zone`, whatever the app's, so that the task runs when the user meant; `now` is in milliseconds since the
    /// Unix epoch.
    pub fn drafted(&self, typed: &Typed, offered: &Offered, zone: &TimeZone, now: u64) -> Result<NewSchedule, String> {
        if typed.prompt.trim().is_empty() {
            return Err("A scheduled task needs a prompt.".to_owned());
        }
        let project = offered.projects.iter().find(|project| project.id == self.project);
        let project = project.ok_or("The project chosen is no longer listed: choose another.")?;
        if let Some(id) = &self.workflow
            && !offered.workflows_of(project.id).any(|workflow| workflow.id == *id)
        {
            return Err("The workflow chosen was removed: choose another.".to_owned());
        }
        let schedule = match self.repeats {
            Repeats::AtTime => {
                let weekdays: Vec<u8> = (0..7u8).filter(|day| self.days[usize::from(*day)]).collect();
                let weekdays = if weekdays.len() == 7 { Vec::new() } else { weekdays };
                Schedule::FixedTime { time_of_day: typed.time.trim().to_owned(), weekdays }
            }
            Repeats::Once => {
                let at = DateTime::strptime(WHEN_FORMAT, typed.when.trim())
                    .ok()
                    .and_then(|at| at.to_zoned_datetime(zone.clone()).ok())
                    .and_then(|at| u64::try_from(at.timestamp().as_millisecond()).ok());
                let run_at = at.ok_or("Write when it runs as 2026-11-28 14:30.")?;
                if run_at <= now {
                    return Err("The run time has passed. Pick a time in the future.".to_owned());
                }
                Schedule::Once { run_at }
            }
            Repeats::Interval => {
                let minutes = typed.every.trim().parse::<u64>().ok().filter(|minutes| *minutes > 0);
                let minutes = minutes.ok_or("Write how many minutes apart it runs, as a whole number.")?;
                Schedule::Interval { every_ms: minutes.saturating_mul(60_000) }
            }
        };
        let title = Some(typed.name.clone()).filter(|name| !name.trim().is_empty());
        let prompt = typed.prompt.clone();
        let model = self.workflow.clone();
        let agent = model.as_ref().map(|_| WORKFLOW_AGENT.to_owned());
        Ok(NewSchedule { title, prompt, schedule, project: project.id, worktree: self.worktree, agent, model })
    }
}
