//! A project's workflows as every app shows them: each with its steps and its script, and the way to take one out to a
//! file, bring one in from a file, and remove one. A file holds the script and nothing else, since a script says its
//! own name and steps. It is read and written here, on the machine the app runs on, as an attachment is, and the
//! project's daemon is sent only the script. A script from a file is kept once the user has seen what it declares.
//!
//! `T` is the app's ticket, under which the daemon's answer comes back.

use super::environment::{Input, InputRow, reason_shown};
use super::projects::{ProjectHeld, Sharing};
use super::{Fit, Line, Mark};
use crate::data::{SeenWorkflow, WORKFLOW_SCRIPT_MOST, Workflow, WorkflowAnswer, WorkflowAsk};
use crate::keys::{Hint, Press};
use crate::local::{folder_as_shown, home, share_or_device};
use crate::machine::ProjectAt;
use crate::message_box::attach;
use crate::response::Response;
use crate::response::project::ProjectResponse;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// What choosing a row of the page, or a key on it, does. A workflow is named by its place in the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkflowRow {
    /// Opens the page, of the project of that checkout.
    Open(ProjectAt),
    Show(usize),
    Read,
    Export,
    /// Chosen only once its question is answered.
    Remove(usize),
    Import,
    /// Goes on with the path typed.
    Submit,
    /// Keeps the script read from the file.
    Keep,
    /// Keeps it in place of that workflow.
    Replace(usize),
    AnotherPath,
    /// Writes over the file that is there.
    Overwrite,
    Back,
}

/// What came of it.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Ask the project's daemon this, as [`crate::client::Client::project_workflows`] does, and hand the ticket to
    /// [`Workflows::sent`].
    Send(WorkflowAsk),
    /// What shows changed whole, so the rows show from their first.
    Anew,
    Done,
    /// The page closes, back to the project's own.
    Close,
    /// Said under the rows.
    Said(String),
}

/// What a confirmation asks, and what going on does.
pub struct Question {
    pub question: String,
    pub says: String,
}

enum Showing {
    List,
    One(usize),
    /// Where the file to bring in is, as typed.
    From(Input),
    Review(Review),
    /// Where to write the workflow, as typed.
    To(usize, Input),
    /// There is a file there already.
    There(usize, Input, PathBuf),
}

/// A script read from a file, and what it declares.
struct Review {
    from: Input,
    script: String,
    name: String,
    steps: Vec<String>,
    /// The project's workflows of that name.
    namesakes: Vec<usize>,
}

enum Waiting {
    List,
    /// For what the script read from the file declares.
    Check(String),
    /// For the script to be kept, which is then among the workflows listed.
    Keep(String),
    /// By the workflow's name.
    Remove(String),
}

pub struct Workflows<T> {
    at: ProjectAt,
    listed: Option<Vec<Workflow>>,
    showing: Showing,
    /// Whether the script of what shows is being read.
    reading: bool,
    waiting: Option<(T, Waiting)>,
    /// What [`Step::Send`] asked and has yet to go.
    asked: Option<Waiting>,
    note: Option<String>,
}

const LOST: &str = "Connection lost. Go back and open this page again after reconnecting.";

fn choice<A: From<WorkflowRow>>(row: WorkflowRow, name: &str, said: &str) -> Line<A> {
    Line::Choice { mark: Mark::Act(row.into()), name: name.to_owned(), said: said.to_owned(), chosen: false }
}

fn say<A>(lines: &mut Vec<Line<A>>, fit: &dyn Fit, text: &str) {
    lines.extend(fit.wrapped(text).into_iter().map(Line::Said));
}

fn steps<A>(lines: &mut Vec<Line<A>>, steps: &[String], fit: &dyn Fit) {
    lines.push(Line::Heading("Steps".to_owned()));
    let numbered = steps.iter().zip(1..).map(|(step, number)| format!("{number}. {}", fit.one_line(step)));
    lines.extend(numbered.map(Line::Said));
}

impl<T: Copy + Eq> Workflows<T> {
    /// Of the project of the checkout at `at`, whose daemon is asked for them by [`WorkflowRow::Open`].
    pub fn new(at: ProjectAt) -> Self {
        Self { at, listed: None, showing: Showing::List, reading: false, waiting: None, asked: None, note: None }
    }

    pub fn project(&self) -> ProjectAt {
        self.at
    }

    /// The ticket its daemon has yet to answer, which an app stops hearing as the page closes.
    pub fn pending(&self) -> Option<T> {
        self.waiting.as_ref().map(|(ticket, _)| *ticket)
    }

    pub fn waiting_for(&self, ticket: T) -> bool {
        self.pending() == Some(ticket)
    }

    /// What [`Step::Send`] asked went under `ticket`.
    pub fn sent(&mut self, ticket: T) {
        self.waiting = self.asked.take().map(|asked| (ticket, asked));
    }

    fn input(&self) -> Option<&Input> {
        match &self.showing {
            Showing::From(input) | Showing::To(_, input) if self.waiting.is_none() => Some(input),
            _ => None,
        }
    }

    fn input_mut(&mut self) -> Option<&mut Input> {
        match &mut self.showing {
            Showing::From(input) | Showing::To(_, input) if self.waiting.is_none() => Some(input),
            _ => None,
        }
    }

    /// Whether a path is asked for.
    pub fn typing(&self) -> bool {
        self.input().is_some()
    }

    /// The path as typed so far, for an app that types it in a field of its own.
    pub fn typed(&self) -> &str {
        self.input().map_or("", path_of)
    }

    pub fn set_typed(&mut self, text: &str) {
        if let Some(input) = self.input_mut() {
            input.set_typed(text);
        }
    }

    pub fn paste(&mut self, text: &str) {
        if let Some(input) = self.input_mut() {
            input.paste(text);
        }
    }

    /// The script being read, each of its lines on one. A carriage return ends a line in Lua, and could otherwise be
    /// drawn as going back over what stands before it.
    pub fn reading(&self) -> Option<String> {
        let script = match &self.showing {
            _ if !self.reading => return None,
            Showing::Review(review) => &review.script,
            Showing::One(at) => &self.listed.as_ref()?.get(*at)?.script,
            _ => return None,
        };
        Some(script.replace("\r\n", "\n").replace('\r', "\n"))
    }

    /// A key: what it does, where it is one of the page's own. While a path is typed, the rest go to it. `back` is the
    /// key that goes back wherever it is bound.
    pub fn key(&mut self, press: &Press, back: bool) -> Option<WorkflowRow> {
        if back || press.matches("escape") {
            return Some(WorkflowRow::Back);
        }
        let input = self.input_mut()?;
        if press.matches("enter") {
            return Some(WorkflowRow::Submit);
        }
        input.key(press);
        None
    }

    /// Does what the row or the key says, moving `cursor` where it lands.
    pub fn step(&mut self, row: WorkflowRow, cursor: &mut Option<WorkflowRow>) -> Step {
        if row == WorkflowRow::Back {
            return self.back(cursor);
        }
        if self.waiting.is_some() {
            return Step::Done;
        }
        self.note = None;
        match row {
            WorkflowRow::Open(_) => return self.ask(WorkflowAsk::List, Waiting::List),
            WorkflowRow::Show(at) => (self.showing, *cursor) = (Showing::One(at), None),
            WorkflowRow::Read => self.reading = true,
            WorkflowRow::Import => self.showing = Showing::From(Input::Path(String::new())),
            WorkflowRow::Export => {
                let (Showing::One(at), Some(listed)) = (&self.showing, &self.listed) else { return Step::Done };
                let Some(workflow) = listed.get(*at) else { return Step::Done };
                self.showing = Showing::To(*at, Input::Path(format!("~/{}.lua", file_name(&workflow.name))));
            }
            WorkflowRow::Remove(at) => {
                let Some(workflow) = self.workflow(at) else { return Step::Done };
                let (workflow, name) = (seen(workflow), workflow.name.clone());
                return self.ask(WorkflowAsk::Remove { workflow }, Waiting::Remove(name));
            }
            WorkflowRow::Submit => return self.submit(),
            WorkflowRow::Keep => return self.keep(None),
            WorkflowRow::Replace(at) => {
                let replaces = self.workflow(at).map(seen);
                return if replaces.is_some() { self.keep(replaces) } else { Step::Done };
            }
            WorkflowRow::AnotherPath => match std::mem::replace(&mut self.showing, Showing::List) {
                Showing::There(at, input, _) => self.showing = Showing::To(at, input),
                showing => self.showing = showing,
            },
            WorkflowRow::Overwrite => {
                let Showing::There(at, _, path) = &self.showing else { return Step::Done };
                let (at, path) = (*at, path.clone());
                return self.write(at, &path, true);
            }
            WorkflowRow::Back => unreachable!("taken above"),
        }
        Step::Anew
    }

    fn workflow(&self, at: usize) -> Option<&Workflow> {
        self.listed.as_ref()?.get(at)
    }

    fn ask(&mut self, ask: WorkflowAsk, waiting: Waiting) -> Step {
        self.asked = Some(waiting);
        Step::Send(ask)
    }

    fn keep(&mut self, replaces: Option<SeenWorkflow>) -> Step {
        let Showing::Review(review) = &self.showing else { return Step::Done };
        let script = review.script.clone();
        self.ask(WorkflowAsk::Import { script: script.clone(), replaces }, Waiting::Keep(script))
    }

    fn back(&mut self, cursor: &mut Option<WorkflowRow>) -> Step {
        self.note = None;
        if std::mem::take(&mut self.reading) {
            *cursor = Some(WorkflowRow::Read);
            return Step::Anew;
        }
        match &self.waiting {
            // The path is typed again.
            Some((_, Waiting::Check(_))) => {
                self.waiting = None;
                return Step::Anew;
            }
            Some(_) => return Step::Close,
            None => {}
        }
        self.showing = match std::mem::replace(&mut self.showing, Showing::List) {
            Showing::List => return Step::Close,
            Showing::One(at) => {
                *cursor = Some(WorkflowRow::Show(at));
                Showing::List
            }
            Showing::From(_) => {
                *cursor = Some(WorkflowRow::Import);
                Showing::List
            }
            Showing::Review(review) => Showing::From(review.from),
            Showing::To(at, _) => {
                *cursor = Some(WorkflowRow::Export);
                Showing::One(at)
            }
            Showing::There(at, input, _) => Showing::To(at, input),
        };
        Step::Anew
    }

    fn submit(&mut self) -> Step {
        let Some(input) = self.input() else { return Step::Done };
        let typed = path_of(input).trim().to_owned();
        if typed.is_empty() {
            return Step::Said("Enter a path.".to_owned());
        }
        let home = home().map(|home| home.to_string_lossy().into_owned());
        if let Showing::To(at, _) = self.showing {
            return match named(&typed, home.as_deref()) {
                Ok(path) => self.write(at, &path, false),
                Err(why) => Step::Said(why),
            };
        }
        // A terminal writes the path of a file dropped on it as a shell would take it.
        let dropped = attach::paths(&typed, home.as_deref()).filter(|paths| paths.len() == 1);
        let path = dropped.and_then(|mut paths| paths.pop()).map_or_else(|| named(&typed, home.as_deref()), Ok);
        match path.and_then(|path| script_in(&path).map_err(|why| format!("Not imported: {why}"))) {
            Ok(script) => self.ask(WorkflowAsk::Check { script: script.clone() }, Waiting::Check(script)),
            Err(why) => Step::Said(why),
        }
    }

    fn write(&mut self, at: usize, path: &Path, over: bool) -> Step {
        let Some(workflow) = self.workflow(at) else { return Step::Done };
        let written = match over {
            true => fs::write(path, &workflow.script),
            false => new_file(path, &workflow.script),
        };
        let home = home().map(|home| home.to_string_lossy().into_owned());
        let shown = folder_as_shown(&path.to_string_lossy(), home.as_deref());
        match written {
            Ok(()) => {
                self.note = Some(format!("Exported to {shown}"));
                self.showing = Showing::One(at);
                Step::Anew
            }
            Err(_) if path.is_dir() => Step::Said(format!("Not exported: {shown} is a folder. Add a file name.")),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                self.showing = match std::mem::replace(&mut self.showing, Showing::List) {
                    Showing::To(at, input) => Showing::There(at, input, path.to_owned()),
                    showing => showing,
                };
                Step::Anew
            }
            Err(error) => Step::Said(format!("Not exported: {shown} could not be written: {error}.")),
        }
    }

    /// The daemon's answer, or none where the link dropped first, moving `cursor` where it lands. Says what to tell
    /// where it is not what was asked for.
    pub fn heard(
        &mut self,
        answer: Option<&Response>,
        fit: &dyn Fit,
        cursor: &mut Option<WorkflowRow>,
    ) -> Option<String> {
        let (_, waiting) = self.waiting.take()?;
        let answer = match answer {
            Some(Response::Project(ProjectResponse::Workflows(answer))) => answer,
            Some(Response::Refused(why)) => {
                let why = reason_shown(fit, why);
                return Some(match waiting {
                    Waiting::List => why,
                    Waiting::Check(_) => format!("Not imported, as the file does not load as a workflow: {why}"),
                    Waiting::Keep(_) => format!("Not imported: {why}"),
                    Waiting::Remove(_) => format!("Not removed: {why}"),
                });
            }
            _ => return Some(LOST.to_owned()),
        };
        match (answer, waiting) {
            (WorkflowAnswer::Declares { name, steps, namesakes }, Waiting::Check(script)) => {
                let Showing::From(from) = std::mem::replace(&mut self.showing, Showing::List) else { return None };
                let listed = self.listed.iter().flatten().enumerate();
                let namesakes: Vec<_> =
                    listed.filter(|(_, held)| namesakes.contains(&held.id)).map(|(at, _)| at).collect();
                *cursor = namesakes.is_empty().then_some(WorkflowRow::Keep);
                let (name, steps) = (name.clone(), steps.clone());
                self.showing = Showing::Review(Review { from, script, name, steps, namesakes });
            }
            (WorkflowAnswer::Listed { workflows }, waiting) => {
                self.showing = Showing::List;
                match waiting {
                    Waiting::Keep(script) => {
                        let kept = workflows.iter().position(|workflow| workflow.script == script);
                        *cursor = kept.map(WorkflowRow::Show);
                        self.note = kept.map(|at| format!("Imported “{}”.", fit.one_line(&workflows[at].name)));
                    }
                    Waiting::Remove(name) => {
                        *cursor = None;
                        self.note = Some(format!("Removed “{}”.", fit.one_line(&name)));
                    }
                    Waiting::List | Waiting::Check(_) => {}
                }
                self.listed = Some(workflows.clone());
            }
            (WorkflowAnswer::Declares { .. }, _) => {}
        }
        None
    }

    /// The project, among those the projects page shows.
    fn held<'a>(&self, held: &'a [ProjectHeld]) -> Option<&'a ProjectHeld> {
        held.iter().find(|project| project.checkouts.iter().any(|checkout| checkout.at == self.at))
    }

    pub fn title(&self, held: &[ProjectHeld], fit: &dyn Fit) -> String {
        let project = self.held(held).map_or("", |project| project.name.as_str());
        let of = |at: usize| self.workflow(at).map_or_else(String::new, |workflow| fit.one_line(&workflow.name));
        let title = match &self.showing {
            Showing::List => "Workflows".to_owned(),
            Showing::One(at) => of(*at),
            Showing::From(_) => "Import a workflow".to_owned(),
            Showing::Review(review) => format!("Import {}", fit.one_line(&review.name)),
            Showing::To(at, _) | Showing::There(at, ..) => format!("Export {}", of(*at)),
        };
        format!("{title} · {project}")
    }

    pub fn hints(&self, cursor: Option<WorkflowRow>) -> Vec<Hint> {
        if self.reading {
            return vec![Hint::own("esc", "back"), Hint::own("↑↓ pgup pgdn", "scroll")];
        }
        if self.typing() {
            let enter = if matches!(self.showing, Showing::To(..)) { "export" } else { "next" };
            return vec![
                Hint::control("enter", enter),
                Hint::control("esc", "cancel"),
                Hint::control("ctrl+u", "clear"),
            ];
        }
        if self.waiting.is_some() {
            return vec![Hint::own("esc", "back")];
        }
        let enter = cursor.map(|row| Hint::own("enter", row.does()));
        enter.into_iter().chain([Hint::own("esc", "back"), Hint::own("↑↓", "move")]).collect()
    }

    /// What is asked to be typed, row by row, while it is.
    pub fn asking(&self) -> Option<Vec<InputRow<'_>>> {
        let typed = path_of(self.input()?);
        let (heading, help) = match &self.showing {
            Showing::To(..) => ("Save to a file on this machine", "The file holds the workflow’s script alone."),
            _ => (
                "A file on this machine",
                "The file is a workflow’s script. You see what it declares before it is kept. Importing it starts nothing.",
            ),
        };
        Some(vec![
            InputRow::Heading(heading.to_owned()),
            InputRow::Field { typed, placeholder: None },
            InputRow::Help("Enter an absolute path, or start with ~/.".to_owned()),
            InputRow::Help(help.to_owned()),
        ])
    }

    /// The page's rows, while no path is typed and no script is read.
    pub fn lines<A: From<WorkflowRow>>(&self, held: &[ProjectHeld], fit: &dyn Fit) -> Vec<Line<A>> {
        if let Some((_, waiting)) = &self.waiting {
            return vec![Line::Said(
                match waiting {
                    Waiting::List => "Reading the workflows…",
                    Waiting::Check(_) => "Reading the file…",
                    Waiting::Keep(_) => "Importing…",
                    Waiting::Remove(_) => "Removing…",
                }
                .to_owned(),
            )];
        }
        let sharing = self.held(held).and_then(|project| project.workflows.as_ref()).map(|(_, sharing)| sharing);
        let mut lines = Vec::new();
        if let Some(note) = &self.note {
            say(&mut lines, fit, note);
        }
        let Some(listed) = &self.listed else {
            say(&mut lines, fit, "The workflows could not be read.");
            return lines;
        };
        match &self.showing {
            Showing::List => {
                if let Some(Sharing::Only(machine)) = sharing {
                    let why = format!("These stay on {machine}, as the project has no Git remote to share them by.");
                    say(&mut lines, fit, &why);
                }
                lines.push(choice(WorkflowRow::Import, "Import a workflow", "From a file on this machine"));
                lines.push(Line::Heading("Workflows".to_owned()));
                if listed.is_empty() {
                    say(&mut lines, fit, "None yet. Ask an agent in this project to write one.");
                }
                for (at, workflow) in listed.iter().enumerate() {
                    let said = match self.later(workflow) {
                        Some(later) => format!("Earlier version of {}", fit.one_line(&later.name)),
                        None => fit.one_line(&workflow.steps.join(", ")),
                    };
                    lines.push(choice(WorkflowRow::Show(at), &fit.cut_name(&fit.one_line(&workflow.name)), &said));
                }
            }
            Showing::One(at) => {
                let Some(workflow) = listed.get(*at) else { return lines };
                if let Some(later) = self.later(workflow) {
                    let later = fit.one_line(&later.name);
                    let why = format!(
                        "“{later}” was changed on two machines while they were apart. This is the earlier version, kept \
                         so that nothing is lost. Ask an agent to combine the two, or remove the one you don’t want."
                    );
                    say(&mut lines, fit, &why);
                }
                lines.push(choice(WorkflowRow::Read, "Read script", ""));
                lines.push(choice(WorkflowRow::Export, "Export", "To a file on this machine"));
                lines.push(choice(WorkflowRow::Remove(*at), "Remove", ""));
                steps(&mut lines, &workflow.steps, fit);
            }
            Showing::Review(review) => {
                lines.push(Line::Status { name: "File".to_owned(), said: fit.one_line(path_of(&review.from)) });
                let name = fit.one_line(&review.name);
                if review.namesakes.is_empty() {
                    let trust = "Once imported, it can be started in this project. It can start agents and run commands \
                                 with the permissions of the thread it is started in.";
                    say(&mut lines, fit, trust);
                } else {
                    let why = format!(
                        "This project already has a workflow named “{name}”. Replacing it cannot be undone. To keep \
                         both, change the name in the file and import it again."
                    );
                    say(&mut lines, fit, &why);
                }
                lines.push(choice(WorkflowRow::Read, "Read script", "From the file"));
                if review.namesakes.is_empty() {
                    lines.push(choice(WorkflowRow::Keep, "Import", ""));
                }
                for at in &review.namesakes {
                    let Some(workflow) = listed.get(*at) else { continue };
                    let named = format!("Replace {}", fit.one_line(&workflow.name));
                    let said = if self.later(workflow).is_some() { "The earlier version" } else { "" };
                    lines.push(choice(WorkflowRow::Replace(*at), &named, said));
                }
                steps(&mut lines, &review.steps, fit);
            }
            Showing::There(_, input, _) => {
                say(&mut lines, fit, &format!("There is already a file at {}", path_of(input)));
                lines.push(choice(WorkflowRow::AnotherPath, "Choose another path", ""));
                lines.push(choice(WorkflowRow::Overwrite, "Replace the file", "Its contents are lost"));
            }
            Showing::From(_) | Showing::To(..) => {}
        }
        lines
    }

    /// The one it is an earlier version of.
    fn later(&self, workflow: &Workflow) -> Option<&Workflow> {
        let of = workflow.copy_of?;
        self.listed.iter().flatten().find(|other| other.id == of)
    }

    /// The question of a row that asks one, while it can still be chosen.
    pub fn question(&self, row: WorkflowRow, held: &[ProjectHeld], fit: &dyn Fit) -> Option<Question> {
        let WorkflowRow::Remove(at) = row else { return None };
        let name = fit.one_line(&self.workflow(at)?.name);
        let sharing = self.held(held).and_then(|project| project.workflows.as_ref()).map(|(_, sharing)| sharing);
        let shared = if sharing == Some(&Sharing::Group) { "It goes from every machine of the group. " } else { "" };
        let says = format!("{shared}Runs already started keep their script.");
        Some(Question { question: format!("Remove “{name}”?"), says })
    }
}

impl WorkflowRow {
    pub fn does(self) -> &'static str {
        match self {
            WorkflowRow::Remove(_) => "remove",
            WorkflowRow::Keep => "import",
            WorkflowRow::Replace(_) | WorkflowRow::Overwrite => "replace",
            _ => "open",
        }
    }

    /// The word of the button that goes on, where the row asks first.
    pub fn confirmation(self) -> Option<&'static str> {
        matches!(self, WorkflowRow::Remove(_)).then_some("Remove")
    }
}

fn seen(workflow: &Workflow) -> SeenWorkflow {
    SeenWorkflow { id: workflow.id, script: workflow.script.clone() }
}

fn path_of(input: &Input) -> &str {
    match input {
        Input::Path(path) => path,
        _ => "",
    }
}

/// A workflow's name as a file's: its letters and digits, in lower case, and a hyphen for what is between them.
fn file_name(name: &str) -> String {
    let words = name.split(|char: char| !char.is_alphanumeric()).filter(|word| !word.is_empty());
    let name = words.map(str::to_lowercase).collect::<Vec<_>>().join("-");
    if name.is_empty() { "workflow".to_owned() } else { name }
}

fn named(typed: &str, home: Option<&str>) -> Result<PathBuf, String> {
    let path = match (typed.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => Path::new(home).join(rest),
        _ => PathBuf::from(typed),
    };
    if path.is_absolute() && !share_or_device(&path) {
        Ok(path)
    } else {
        Err("Enter an absolute path, or start with ~/.".to_owned())
    }
}

fn script_in(path: &Path) -> Result<String, String> {
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let unread = |error: io::Error| format!("{name} could not be read: {error}.");
    // A pipe would be waited on for good.
    if !fs::metadata(path).map_err(unread)?.is_file() {
        return Err(format!("{name} is not a file."));
    }
    let too_long = || format!("{name} is longer than the {WORKFLOW_SCRIPT_MOST} characters a script may have.");
    let most = WORKFLOW_SCRIPT_MOST * char::MAX_LEN_UTF8;
    let mut bytes = Vec::new();
    File::open(path).and_then(|file| file.take(most as u64 + 1).read_to_end(&mut bytes)).map_err(unread)?;
    if bytes.len() > most {
        return Err(too_long());
    }
    let script = String::from_utf8(bytes).map_err(|_| format!("{name} is not text."))?;
    if script.chars().count() > WORKFLOW_SCRIPT_MOST { Err(too_long()) } else { Ok(script) }
}

fn new_file(path: &Path, text: &str) -> io::Result<()> {
    OpenOptions::new().write(true).create_new(true).open(path)?.write_all(text.as_bytes())
}
