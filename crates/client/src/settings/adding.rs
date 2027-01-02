//! Adding a project to another machine, as every app shows it: which machine, the folder there and how it gets the
//! files, then how it goes and what came of it. The daemons carry on when the page closes. An app sends what
//! [`Adding::step`] asks, draws the rows, and takes the keys.
//!
//! `T` is the app's ticket, under which a daemon's answer comes back.

use super::environment::{Input, InputRow};
use super::projects::{ProjectHeld, beginning};
use super::{Fit, Line, Mark};
use crate::data::{CheckoutAdded, CheckoutId, CheckoutStep, Project, ProjectSource, suggested_file};
use crate::group::{Group, GroupKey};
use crate::keys::{Hint, Press};
use crate::machine::{FolderAt, Machine, ProjectAt, Roster};
use crate::response::Response;
use crate::response::machines::MachinesResponse;
use crate::response::project::ProjectResponse;
use lithium_protocol::MemberId;
use lithium_protocol::request::{AddCheckout, StopCheckout};
use std::collections::BTreeSet;

/// What choosing a row of the page, or a key on it, does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Add {
    /// Opens the page, of the project of that checkout.
    Open(ProjectAt),
    To(Machine),
    Folder,
    How(Method),
    Setup,
    /// The files the project shares already, all of them or none.
    Shared,
    File(usize),
    Go,
    Stop,
    Submit,
    /// A new thread in the checkout added.
    Start,
    Back,
}

/// Where the other machine gets its files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Clone,
    Copy,
    Existing,
}

impl Method {
    fn suggested_folder(self, source: &ProjectSource) -> String {
        match (&source.within, self) {
            (Some(path), Self::Copy | Self::Existing) => format!("{}/{path}", source.folder),
            _ => source.folder.clone(),
        }
    }
}

/// What came of it.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Ask the checkout's daemon for its environment, as [`crate::client::Client::project_environment`] does, and hand
    /// the ticket to [`Adding::sent`].
    Inspect(ProjectAt),
    /// Ask the machine for this, as [`crate::client::Client::add_checkout`] does, and hand the ticket to
    /// [`Adding::sent`].
    Send(Machine, Box<AddCheckout>),
    /// Ask the machine to stop adding to that folder, as [`crate::client::Client::stop_checkout`] does.
    Stop(Machine, StopCheckout),
    /// A new thread there: where the page's own can move there, it does, with what is typed for it.
    Start(FolderAt),
    /// What shows changed whole, so the rows show from their first.
    Anew,
    Done,
    /// The page closes, as [`Kept::close`] does it, back to the project's row.
    Close,
    /// Said under the rows.
    Said(&'static str),
}

/// A machine a project can be added to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub machine: Machine,
    member: Option<MemberId>,
    /// As a sentence has it.
    pub name: String,
    /// Whether the user can start threads there.
    pub hosts: bool,
}

/// What adding a project offers, where there is a machine to add it to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    /// The checkout that is asked what another machine needs, whose private files come with the project.
    pub from: ProjectAt,
    source_name: String,
    pub targets: Vec<Target>,
    pub setup: Option<String>,
}

/// The machines that take work, are up and have no checkout of the project, where a checkout of it is up to add it
/// from, which comes with them: the preferred one first.
pub fn targets<'a>(
    group: &Group<'a>,
    roster: &Roster,
    up: &dyn Fn(Machine) -> bool,
) -> Option<((ProjectAt, &'a Project), Vec<Machine>)> {
    if !matches!(group.key, GroupKey::Project(_) | GroupKey::Repository(_)) {
        return None;
    }
    let from = group.members().find(|(at, _)| !roster.is_limited(at.machine) && up(at.machine))?;
    let has = |machine| group.members().any(|(at, _)| at.machine == machine);
    let takes = |machine: &Machine| !roster.runs_no_work(*machine) && up(*machine) && !has(*machine);
    let machines: Vec<_> = roster.all().into_iter().filter(takes).collect();
    (!machines.is_empty()).then_some((from, machines))
}

/// As [`targets`] has them, named for the page.
pub fn offer(group: &Group, roster: &Roster, up: &dyn Fn(Machine) -> bool, fit: &dyn Fit) -> Option<Offer> {
    let ((from, project), machines) = targets(group, roster, up)?;
    let named = |machine| Target {
        machine,
        member: roster.member_id(machine).cloned(),
        name: fit.one_line(&roster.name(machine)),
        hosts: roster.hosts_projects(machine),
    };
    let targets = machines.into_iter().map(named).collect();
    let source_name = fit.one_line(&roster.name(from.machine));
    Some(Offer { from, source_name, targets, setup: project.setup().map(|setup| setup.command.clone()) })
}

pub struct Adding<T> {
    /// The project as the list names it.
    project: String,
    offer: Offer,
    to: usize,
    /// What the checkout it is added from says of itself.
    source: Option<(CheckoutId, ProjectSource)>,
    folder: String,
    method: Method,
    /// The folder, while it is typed.
    input: Option<Input>,
    sets_up: bool,
    /// The files the project shares already, and whether the new checkout takes part.
    shared: Vec<String>,
    takes_part: bool,
    /// Ignored files the project does not share yet, with whether it is to.
    files: Vec<(String, bool)>,
    stage: Stage<T>,
}

enum Stage<T> {
    Asking(Option<T>),
    /// With why the last try, or the checkout asked, came to nothing.
    Choosing(Option<String>),
    Working {
        ticket: T,
        step: CheckoutStep,
        stopping: bool,
    },
    Added(CheckoutAdded),
}

impl<T: Copy + Eq> Adding<T> {
    /// Of the project as the list names it. What the page asks first comes of [`Add::Open`].
    fn new(project: String, offer: Offer) -> Self {
        Self {
            project,
            to: 0,
            source: None,
            folder: String::new(),
            method: Method::Clone,
            input: None,
            sets_up: offer.setup.is_some(),
            shared: Vec::new(),
            takes_part: false,
            files: Vec::new(),
            stage: Stage::Asking(None),
            offer,
        }
    }

    fn target(&self) -> &Target {
        &self.offer.targets[self.to]
    }

    fn is_working(&self) -> bool {
        matches!(self.stage, Stage::Working { .. })
    }

    /// The ticket a daemon has yet to answer to its end.
    fn pending(&self) -> Option<T> {
        match self.stage {
            Stage::Asking(ticket) => ticket,
            Stage::Working { ticket, .. } => Some(ticket),
            Stage::Choosing(_) | Stage::Added(_) => None,
        }
    }

    /// What [`Step::Inspect`] or [`Step::Send`] asked went under `ticket`.
    pub fn sent(&mut self, ticket: T) {
        self.stage = match self.stage {
            Stage::Asking(_) => Stage::Asking(Some(ticket)),
            _ => Stage::Working { ticket, step: CheckoutStep::default(), stopping: false },
        };
    }

    /// A daemon's answer, or none where the link dropped first. Moves `cursor` where what shows changed whole.
    fn heard(&mut self, answer: Option<&Response>, fit: &dyn Fit, cursor: &mut Option<Add>) {
        let machine = &self.offer.targets[self.to].name;
        let failed = |why: &str| Stage::Choosing(Some(fit.reason(why)));
        self.stage = match (&mut self.stage, answer) {
            (Stage::Working { step, .. }, Some(Response::Project(ProjectResponse::Adding(now)))) => {
                return step.clone_from(now);
            }
            (Stage::Working { .. }, Some(Response::Project(ProjectResponse::Added(ended)))) => match ended {
                Ok(added) => Stage::Added(added.clone()),
                Err(why) => failed(why),
            },
            (Stage::Working { step, .. }, None) if *step == CheckoutStep::default() => {
                Stage::Choosing(Some(format!("Cannot reach {machine}. Check its connection, then try again.")))
            }
            (Stage::Working { .. }, None) => Stage::Choosing(Some(format!(
                "The connection to {machine} was lost. It may still be working there. Add it again to follow it."
            ))),
            (Stage::Asking(_), Some(Response::Machines(MachinesResponse::Environment(status)))) => {
                let kept_here = |path: &String| status.choices.local.contains(path);
                self.shared = status.choices.shared.files.iter().cloned().collect();
                self.takes_part = !self.shared.is_empty();
                self.files = status
                    .candidates
                    .iter()
                    .filter(|path| !kept_here(path) && !status.choices.shared.files.contains(*path))
                    .map(|path| (path.clone(), suggested_file(path)))
                    .collect();
                self.source = status.source.clone().map(|source| (status.here.clone(), source));
                if let Some((_, source)) = &self.source {
                    self.method = if source.remote.is_empty() { Method::Copy } else { Method::Clone };
                    self.folder = self.method.suggested_folder(source);
                }
                Stage::Choosing(self.source.is_none().then(|| {
                    "Update Lithium on the machine that has the project to copy its files or link a folder.".to_owned()
                }))
            }
            (_, Some(Response::Refused(why) | Response::Machines(MachinesResponse::Unanswered(why)))) => failed(why),
            _ => failed("Connection lost. Open this again after reconnecting."),
        };
        *cursor = match self.stage {
            Stage::Added(_) => self.target().hosts.then_some(Add::Start),
            _ => Some(Add::Go),
        };
    }

    /// How it ended, in a line, for where the page no longer shows.
    fn outcome(&self) -> Option<String> {
        let (project, machine) = (&self.project, &self.target().name);
        match &self.stage {
            Stage::Added(added) if added.unfinished.is_empty() => Some(format!("Added {project} to {machine}.")),
            Stage::Added(added) => Some(format!("Added {project} to {machine}. {}", added.unfinished.join(" "))),
            Stage::Choosing(Some(why)) => Some(format!("Adding {project} to {machine}: {why}")),
            _ => None,
        }
    }

    pub fn folder(&self) -> &str {
        &self.folder
    }

    pub fn typing(&self) -> bool {
        self.input.is_some()
    }

    /// A key, with the row under the cursor: what it does, where it is one of the page's own. While the folder is
    /// typed, the rest go to it. `back` is the key that goes back wherever it is bound.
    pub fn key(&mut self, press: &Press, back: bool) -> Option<Add> {
        if back || press.matches("escape") {
            return Some(Add::Back);
        }
        let input = self.input.as_mut()?;
        if press.matches("enter") {
            return Some(Add::Submit);
        }
        input.key(press);
        None
    }

    pub fn paste(&mut self, text: &str) {
        if let Some(input) = &mut self.input {
            input.paste(text);
        }
    }

    /// The text of the field an app types the folder in, set before [`Add::Submit`].
    pub fn set_typed(&mut self, text: &str) {
        if let Some(input) = &mut self.input {
            input.set_typed(text);
        }
    }

    /// Does what the row or the key says, moving `cursor` where it lands.
    pub fn step(&mut self, add: Add, cursor: &mut Option<Add>) -> Step {
        match (add, &mut self.stage) {
            (Add::Back, _) => {
                if self.input.take().is_none() {
                    return Step::Close;
                }
                *cursor = Some(Add::Folder);
                return Step::Anew;
            }
            (Add::Open(_), Stage::Asking(None)) => return Step::Inspect(self.offer.from),
            (Add::Stop, Stage::Working { stopping, .. }) => {
                *stopping = true;
                let copy_to = self.copy_to();
                let machine = if copy_to.is_some() { self.offer.from.machine } else { self.target().machine };
                return Step::Stop(machine, StopCheckout { folder: self.folder.clone(), copy_to });
            }
            (Add::Start, Stage::Added(added)) => {
                let folder = added.folder.clone();
                return Step::Start(FolderAt { machine: self.target().machine, folder });
            }
            (_, Stage::Choosing(_)) if self.source.is_some() => {}
            _ => return Step::Done,
        }
        match add {
            Add::To(machine) => {
                self.to = self.offer.targets.iter().position(|target| target.machine == machine).unwrap_or(self.to);
            }
            Add::Folder => {
                self.input = Some(Input::Path(self.folder.clone()));
                return Step::Anew;
            }
            Add::Submit => {
                let Some(Input::Path(typed)) = &self.input else { return Step::Done };
                if typed.trim().is_empty() {
                    return Step::Said("Enter a folder.");
                }
                self.folder = typed.trim().to_owned();
                self.input = None;
                *cursor = Some(Add::Folder);
                return Step::Anew;
            }
            Add::How(method) => {
                let (_, source) = self.source.as_ref().unwrap();
                if self.folder == self.method.suggested_folder(source) {
                    self.folder = method.suggested_folder(source);
                }
                if (self.method == Method::Existing) != (method == Method::Existing) {
                    self.sets_up = method != Method::Existing && self.offer.setup.is_some();
                }
                self.method = method;
            }
            Add::Setup => self.sets_up = !self.sets_up,
            Add::Shared => {
                self.takes_part = !self.takes_part;
                if !self.takes_part {
                    self.files.iter_mut().for_each(|(_, comes)| *comes = false);
                }
            }
            Add::File(at) => {
                if let Some((_, comes)) = self.files.get_mut(at) {
                    *comes = !*comes;
                    self.takes_part |= *comes && !self.shared.is_empty();
                }
            }
            Add::Go => {
                if self.method == Method::Copy && self.copy_to().is_none() {
                    return Step::Said("This machine is no longer available. Reopen the project and choose a machine.");
                }
                *cursor = Some(Add::Stop);
                return Step::Send(self.target().machine, Box::new(self.asked()));
            }
            _ => {}
        }
        Step::Done
    }

    fn copy_to(&self) -> Option<MemberId> {
        self.target().member.clone().filter(|_| self.method == Method::Copy)
    }

    fn asked(&self) -> AddCheckout {
        let (from, source) = self.source.clone().expect("only a project with a source is added");
        let files: BTreeSet<_> = self.files.iter().filter(|(_, comes)| *comes).map(|(path, _)| path.clone()).collect();
        AddCheckout {
            assign_to: None,
            identity: source.identity,
            register: self.method == Method::Existing,
            copy_to: self.copy_to(),
            remote: if self.method == Method::Clone { source.remote } else { String::new() },
            within: source.within.filter(|_| self.method == Method::Clone),
            folder: self.folder.clone(),
            from,
            files: (self.takes_part || !files.is_empty()).then_some(files),
            setup: self.offer.setup.clone().filter(|_| self.sets_up),
        }
    }

    pub fn title(&self) -> String {
        match self.stage {
            Stage::Working { .. } | Stage::Added(_) => format!("Add {} to {}", self.project, self.target().name),
            Stage::Asking(_) | Stage::Choosing(_) => format!("Add {} to another machine", self.project),
        }
    }

    pub fn hints(&self, cursor: Option<Add>) -> Vec<Hint> {
        if self.typing() {
            return vec![
                Hint::control("enter", "use"),
                Hint::control("esc", "cancel"),
                Hint::control("ctrl+u", "clear"),
            ];
        }
        let enter = cursor.and_then(|add| match add {
            Add::Go => Some("add"),
            Add::To(_) | Add::How(_) => Some("choose"),
            Add::Folder => Some("change"),
            Add::Setup | Add::Shared | Add::File(_) => Some("toggle"),
            Add::Stop => Some("stop"),
            Add::Start => Some("start"),
            Add::Open(_) | Add::Submit | Add::Back => None,
        });
        let mut hints: Vec<_> = enter.map(|does| Hint::own("enter", does)).into_iter().collect();
        hints.push(Hint::own("esc", if self.is_working() { "leave it running" } else { "back" }));
        hints.push(Hint::own("↑↓", "move"));
        hints
    }

    /// What is asked to be typed, row by row, while it is asked.
    pub fn asking(&self) -> Option<Vec<InputRow<'_>>> {
        let Some(Input::Path(typed)) = &self.input else { return None };
        Some(vec![
            InputRow::Heading(format!("Folder on {}", self.target().name)),
            InputRow::Field { typed, placeholder: None },
            InputRow::Help(match self.method {
                Method::Existing => "Choose an existing folder that holds this project. ~ is the home folder.".into(),
                Method::Copy => "Choose an empty folder or a new one. ~ is the home folder.".into(),
                Method::Clone => {
                    "The repository goes in this folder itself, which is made if needed. ~ is the home folder.".into()
                }
            }),
        ])
    }

    /// The page's rows while nothing is typed. A file's name is one line, which an app cuts to fit.
    pub fn lines<A: From<Add>>(&self, fit: &dyn Fit) -> Vec<Line<A>> {
        let choice = |add: Add, name: &str, said: &str, chosen| Line::Choice {
            mark: Mark::Act(add.into()),
            name: fit.one_line(name),
            said: fit.one_line(said),
            chosen,
        };
        let said = |text: &str| fit.wrapped(text).into_iter().map(Line::Said).collect::<Vec<_>>();
        let machine = &self.target().name;
        let mut lines = Vec::new();
        match &self.stage {
            Stage::Asking(_) => lines.push(Line::Said("Checking the project…".into())),
            Stage::Working { step, stopping, .. } => {
                let doing = if *stopping { "Stopping" } else { &step.doing };
                let doing = if doing.is_empty() { "Starting" } else { doing };
                lines.push(Line::Heading(fit.one_line(doing)));
                lines.push(Line::Said(fit.one_line(&step.said)));
                lines.push(choice(Add::Stop, "Stop", "", false));
                lines.extend(said(&format!(
                    "You can leave this page. {machine} does the work, and finishes it even if you close Lithium, but \
                     only an open Lithium can say how it went."
                )));
            }
            Stage::Added(added) => {
                lines.push(Line::Heading(format!("Added to {machine}")));
                lines.push(Line::Said(fit.one_line(&added.folder)));
                lines.extend(added.unfinished.iter().flat_map(|why| said(why)));
                if self.target().hosts {
                    lines.push(choice(Add::Start, "Start a thread", &format!("On {machine}"), false));
                }
            }
            Stage::Choosing(why) => {
                lines.extend(why.iter().flat_map(|why| said(why)));
                if self.source.is_some() {
                    self.choices(&mut lines, &choice, &said);
                }
            }
        }
        lines
    }

    fn choices<A>(
        &self,
        lines: &mut Vec<Line<A>>,
        choice: &dyn Fn(Add, &str, &str, bool) -> Line<A>,
        said: &dyn Fn(&str) -> Vec<Line<A>>,
    ) {
        let machine = &self.target().name;
        let how = match self.method {
            Method::Clone => "Clone the repository",
            Method::Copy => "Copy current files",
            Method::Existing => "Link the existing project folder",
        };
        lines.push(choice(Add::Go, &format!("Add to {machine}"), how, false));
        lines.push(Line::Heading("Machine".into()));
        for (at, target) in self.offer.targets.iter().enumerate() {
            lines.push(choice(Add::To(target.machine), &beginning(&target.name), "", at == self.to));
        }
        if let Some((_, source)) = &self.source
            && source.identity.is_some()
        {
            lines.push(Line::Heading("Project files".into()));
            let method = |how, title: &str, detail: &str| choice(Add::How(how), title, detail, self.method == how);
            if !source.remote.is_empty() {
                lines.push(method(Method::Clone, "Clone the repository", &source.remote));
            }
            lines.push(method(Method::Copy, "Copy current files", &format!("From {}", self.offer.source_name)));
            lines.push(method(Method::Existing, "Use existing folder", "Keep the files already there"));
            if self.method == Method::Copy {
                lines.extend(said("Includes uncommitted changes and Git history. Dependencies, build caches, ignored files and private files stay behind. Choose private files separately."));
            }
        }
        lines.push(Line::Heading("Folder".into()));
        lines.push(choice(Add::Folder, &self.folder, "", false));
        if let Some(setup) = &self.offer.setup {
            lines.push(Line::Heading("Setup command".into()));
            lines.push(choice(Add::Setup, "Run it there", setup, self.sets_up));
        }
        if self.shared.is_empty() && self.files.is_empty() {
            return;
        }
        lines.push(Line::Heading("Private files".into()));
        lines.extend(said("Each file chosen is shared and stays the same on every machine that takes part."));
        if !self.shared.is_empty() {
            lines.push(choice(Add::Shared, "Files shared already", &self.shared.join(", "), self.takes_part));
        }
        for (at, (path, comes)) in self.files.iter().enumerate() {
            lines.push(choice(Add::File(at), path, "", *comes));
        }
    }
}

/// The page as an app keeps it, one at a time: past its closing while the machine works, so that the project's row
/// shows it again, and until the row is chosen again where it failed meanwhile.
pub struct Kept<T> {
    page: Option<Adding<T>>,
    shown: bool,
}

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self { page: None, shown: false }
    }
}

impl<T: Copy + Eq> Kept<T> {
    /// The page, while it shows.
    pub fn page(&self) -> Option<&Adding<T>> {
        self.page.as_ref().filter(|_| self.shown)
    }

    pub fn page_mut(&mut self) -> Option<&mut Adding<T>> {
        self.page.as_mut().filter(|_| self.shown)
    }

    /// Shows the page of the project with a checkout at `at`, of those `held`: the one kept, where it is that
    /// project's, or a new one, which [`Add::Open`] then starts. Says why not, where it cannot.
    pub fn open(&mut self, at: ProjectAt, held: &[ProjectHeld]) -> Result<(), String> {
        let found = held.iter().find(|project| project.checkouts.iter().any(|checkout| checkout.at == at));
        let Some(project) = found else { return Err("This project is no longer available.".to_owned()) };
        match &self.page {
            Some(page) if project.checkouts.iter().any(|checkout| checkout.at == page.offer.from) => {}
            Some(page) if page.is_working() => {
                let (other, machine) = (&page.project, &page.target().name);
                return Err(format!("Still adding {other} to {machine}. Add this one once that ends."));
            }
            _ => {
                let offer = project.offer.clone();
                let offer = offer.ok_or("No other connected machine can take this project now.")?;
                self.page = Some(Adding::new(project.name.clone(), offer));
            }
        }
        self.shown = true;
        Ok(())
    }

    /// The page goes, and is kept where the machine works. Says whose row it was opened from, and the ticket whose
    /// answer no longer matters.
    pub fn close(&mut self) -> Option<(ProjectAt, Option<T>)> {
        let page = self.page()?;
        let closed = (page.offer.from, page.pending().filter(|_| !page.is_working()));
        if !page.is_working() {
            self.page = None;
        }
        self.shown = false;
        Some(closed)
    }

    pub fn waiting_for(&self, ticket: T) -> bool {
        self.page.as_ref().is_some_and(|page| page.pending() == Some(ticket))
    }

    /// Takes the answer the page waits for, as [`Self::waiting_for`] says, or none where the link dropped first. Says
    /// how it ended where the page no longer shows it, and moves `cursor` where it does and what shows changed whole.
    pub fn heard(&mut self, answer: Option<&Response>, fit: &dyn Fit, cursor: &mut Option<Add>) -> Option<String> {
        let page = self.page.as_mut()?;
        if self.shown {
            page.heard(answer, fit, cursor);
            return None;
        }
        page.heard(answer, fit, &mut None);
        let outcome = page.outcome()?;
        if matches!(page.stage, Stage::Added(_)) {
            self.page = None;
        }
        Some(outcome)
    }

    /// Keeps the row of the project whose page is kept, which may no longer be offered: its last machine without a
    /// checkout has one early in the work, and drops from the list where its connection does.
    pub fn follow(&self, held: &mut [ProjectHeld]) {
        let Some(page) = &self.page else { return };
        let at = page.offer.from;
        let added = held.iter_mut().find(|project| project.checkouts.iter().any(|checkout| checkout.at == at));
        if let Some(project) = added {
            let machine = &page.target().name;
            let said = match page.stage {
                Stage::Working { .. } => format!("Adding to {machine}"),
                _ => format!("See how it went on {machine}"),
            };
            project.adding = Some((at, said));
        }
    }
}
