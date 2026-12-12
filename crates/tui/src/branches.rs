use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog::{PickerKey, SearchPicker};
use crate::dialogs::{Dialog, DialogKind, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Context, Feature, Model};
use crate::fit::{one_line, shown_reason};
use crate::frame::Room;
use crate::keys::{Command, Hint};
use crate::keys_line::KeysLine;
use lithium_client::daemons::Ticket;
use lithium_client::data::{Branch, BranchList, GitStanding, Head};
use lithium_client::machine::Machine;
use lithium_client::response::{GitResponse, Response};
use opentui::input::KeyEvent;
use opentui::prelude::*;
use std::collections::HashMap;

const ASKS: &str = "Search branches...";

const KEYS: &[Hint] =
    &[Hint::own("enter", "choose"), Hint::own("esc", "back"), Hint::own("↑↓", "move"), Hint::own("ctrl+c", "quit")];

#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Branch(String),
    Create,
}

pub struct BranchPicker {
    picker: SearchPicker<Row>,
    /// Whether it chooses the branch a new worktree starts from, rather than one to move the folder to.
    base: bool,
    /// Each switch asked for and not yet answered, by its ticket, with the folder it moves. Heard after the picker is put
    /// away, as an answer comes then, and the page may since have moved to another folder and switched that too.
    switching: HashMap<Ticket, String>,
}

impl BranchPicker {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        Self { picker: SearchPicker::new(app, room, named, clicks, ASKS), base: false, switching: HashMap::new() }
    }

    pub fn on_typed(&self, typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.picker.on_typed(typed);
    }

    pub fn typed(&mut self) {
        self.picker.typed();
    }

    /// A hyphen for each run of spaces, which Git refuses in a name.
    fn new_name(&self) -> String {
        let value = self.picker.input.value();
        let parts = value.split(|char: char| char.is_ascii_whitespace()).filter(|part| !part.is_empty());
        parts.collect::<Vec<_>>().join("-")
    }

    fn rows_of(&self, listed: Option<&BranchList>) -> Vec<Row> {
        let query = self.new_name();
        let lower = query.to_lowercase();
        let branches = branches(listed);
        let found = branches.iter().filter(|branch| branch.name.to_lowercase().contains(&lower));
        let mut rows: Vec<Row> = found.map(|branch| Row::Branch(branch.name.clone())).collect();
        if !self.base && !query.is_empty() && !branches.iter().any(|branch| branch.name == query) {
            rows.push(Row::Create);
        }
        rows
    }
}

fn branches(listed: Option<&BranchList>) -> &[Branch] {
    match listed {
        Some(BranchList::Listed { branches }) => branches,
        _ => &[],
    }
}

fn badge(branch: &Branch) -> Option<&'static str> {
    match () {
        () if branch.current => Some("current"),
        () if branch.remote.is_some() => Some("remote"),
        () if branch.default => Some("default"),
        () => None,
    }
}

impl Dialog for BranchPicker {
    fn view(&self) -> &View {
        &self.picker.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, among the branches", self.picker.named.all())
    }

    fn opened_by(&self) -> Option<Command> {
        Some(Command::Branch)
    }

    fn about_the_thread(&self) -> bool {
        true
    }

    fn shown(&mut self, _: &App, around: &mut dyn DialogSurroundings) {
        let model = around.model();
        let new = model.unsent().new_thread();
        let chosen = match (new.worktree, model.head(&new.folder)) {
            (true, _) => model.new_base(),
            (false, Some(GitStanding::At(Head::Branch(branch)))) => Some(branch),
            (false, _) => None,
        };
        self.base = new.worktree;
        self.picker.show(chosen.map(Row::Branch));
        let on = model.on();
        around.daemons().ask_branches(on, new.folder.clone());
    }

    fn key(&mut self, _: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let listed = listed(&around.model());
        let rows = self.rows_of(listed.as_ref());
        match self.picker.navigate(key, &rows, back) {
            PickerKey::Passed => return DialogOutcome::Passed,
            PickerKey::Back => return DialogOutcome::Close,
            PickerKey::Moved => {}
            PickerKey::Chose(Row::Branch(name)) => {
                if let Some(branch) = branches(listed.as_ref()).iter().find(|branch| branch.name == name) {
                    if self.base {
                        start_from(around, branch.name.clone());
                    } else {
                        self.switching.extend(switch(around, branch.name.clone(), false));
                    }
                }
            }
            PickerKey::Chose(Row::Create) => self.switching.extend(switch(around, self.new_name(), true)),
        }
        DialogOutcome::Took
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        self.picker.point(row)
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        let theme = app.theme();
        let listed = listed(&around.model());
        let rows = self.rows_of(listed.as_ref());
        let said = match listed.as_ref() {
            None => Some(("Loading branches...", theme.muted)),
            Some(BranchList::Unsaid { reason }) => Some((reason.as_str(), theme.error)),
            Some(BranchList::Listed { .. }) if rows.is_empty() => Some(("No branches found.", theme.muted)),
            Some(BranchList::Listed { .. }) => None,
        };
        let all = branches(listed.as_ref());
        let title = if self.base { "Base branch" } else { "Branch" };
        let new_name = self.new_name();
        self.picker.draw(app, title, KEYS, &rows, said, |row, _| match row {
            Row::Branch(name) => {
                let branch = all.iter().find(|branch| branch.name == *name);
                Some((one_line(app, name), branch.and_then(badge).unwrap_or_default().to_owned()))
            }
            Row::Create => Some((format!("Create new branch \"{}\"", one_line(app, &new_name)), String::new())),
        });
    }
}

/// It has no `refresh`: what it draws, its cursor's row included, is read as it draws, and the screen draws the dialog
/// on top again whenever anything in the library moves.
impl Feature for BranchPicker {
    /// While the new thread the page shows is in a repository whose folder is not moving to another branch.
    fn available(&self, _: &App, _: Command, model: &Model) -> bool {
        let Some(folder) = folder(model).filter(|_| model.reachable() && !model.unsent().starting()) else {
            return false;
        };
        let in_repository = matches!(model.head(&folder), Some(GitStanding::At(_)));
        model.offers_worktree() && in_repository && model.switching(&folder).is_none()
    }

    fn run(&mut self, _: &App, _: Command, cx: &mut dyn Context) {
        cx.cover(DialogKind::Branches);
    }

    /// Where the page still shows the folder switched, its branches are listed again, as its own has changed and with
    /// it what a new worktree may start from, and a refusal is said on the page.
    fn heard(&mut self, app: &App, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) {
        let Some(switched) = self.switching.remove(&ticket) else { return };
        let Answer::Response(Response::Git(GitResponse::Switched(done))) = answer else { return };
        let model = cx.model();
        if machine != model.on() || folder(&model).as_ref() != Some(&switched) {
            return;
        }
        if !model.alone() {
            cx.daemons().ask_branches(machine, switched);
        }
        if let Err(refused) = done {
            cx.note(shown_reason(app, &refused));
        }
    }
}

/// The folder of the new thread the page shows, once it has one.
fn folder(model: &Model) -> Option<String> {
    let new = model.unsent().new_thread();
    (model.shown().is_none() && !new.folder.is_empty()).then(|| new.folder.clone())
}

fn listed(model: &Model) -> Option<BranchList> {
    folder(model).and_then(|folder| model.branches(&folder))
}

fn start_from(cx: &mut dyn Context, branch: String) {
    cx.close();
    if cx.model().shown().is_none() {
        cx.daemons().choose_new_base(branch);
    }
}

/// The switch asked, by its ticket and folder.
fn switch(cx: &mut dyn Context, branch: String, create: bool) -> Option<(Ticket, String)> {
    cx.close();
    let model = cx.model();
    let folder = folder(&model)?;
    let on = model.on();
    let ticket = cx.daemons().switch(on, folder.clone(), branch, create).ok()?;
    cx.hear(ticket);
    Some((ticket, folder))
}
