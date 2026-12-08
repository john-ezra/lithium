use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogKind, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Context, Feature, Model};
use crate::fit::{columns, cut_end, one_line, shown_reason};
use crate::frame::Room;
use crate::keys::{Command, Hint};
use crate::keys_line::KeysLine;
use crate::theme::Themed;
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::data::{Branch, BranchList, GitStanding, Head};
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::response::git::GitResponse;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::collections::HashMap;

const ASKS: &str = "Search branches...";

const KEYS: &[Hint] =
    &[Hint::own("enter", "choose"), Hint::own("esc", "back"), Hint::own("↑↓", "move"), Hint::own("ctrl+c", "quit")];

#[derive(Debug, PartialEq, Eq)]
pub enum BranchChoice {
    Back,
    Branch(Branch),
    Create(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Branch(String),
    Create,
}

pub struct BranchPicker {
    pub view: View,
    title: Text,
    input: Input,
    rows: View,
    keys: Text,
    pub named: KeysLine,
    /// Whether it chooses the branch a new worktree starts from, rather than one to move the folder to.
    base: bool,
    cursor: Option<Row>,
    window: Window<Row>,
    room: Room,
    /// Each switch asked for and not yet answered, by its ticket, with the folder it moves. Heard after the picker is put
    /// away, as an answer comes then, and the page may since have moved to another folder and switched that too.
    switching: HashMap<Ticket, String>,
    /// What it last drew from: the page's machine, its new thread's folder, and that folder's branches. `None` until it
    /// draws after opening.
    drawn: Option<(Machine, Option<String>, Option<BranchList>)>,
}

impl BranchPicker {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let input = Input::new(app).placeholder(ASKS).grow(1.0);
        let typing = View::new(app).row().padding_x(1).child(&input);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let body = View::new(app).column().child(&typing).child(&rows);
        let view = dialog::content(app, &title, None, &body, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        let (base, cursor, room, switching) = (false, None, room.clone(), HashMap::new());
        Self { view, title, input, rows, keys, named, base, cursor, window, room, switching, drawn: None }
    }

    pub fn show(&mut self, base: bool, chosen: Option<String>) {
        self.base = base;
        self.cursor = chosen.map(Row::Branch);
        self.input.set_value("");
        self.window.to_first();
        self.view.visible(true);
        self.input.focus();
    }

    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.input.on_change(move |cx, _| typed(cx));
    }

    pub fn typed(&mut self) {
        self.cursor = None;
        self.window.to_first();
    }

    pub fn key(&mut self, key: &KeyEvent, listed: Option<&BranchList>, back: bool) -> Option<Option<BranchChoice>> {
        let rows = self.rows_of(listed);
        let at = self.at(&rows);
        let chose = match () {
            () if key.matches("escape") || back => Some(BranchChoice::Back),
            () if key.matches("up") => {
                self.cursor = at.map_or(rows.first(), |at| rows.get(at.saturating_sub(1))).cloned();
                None
            }
            () if key.matches("down") => {
                self.cursor = rows.get(at.map_or(0, |at| (at + 1).min(rows.len().saturating_sub(1)))).cloned();
                None
            }
            () if key.matches("enter") => at.and_then(|at| self.take(&rows[at], listed)),
            () => return None,
        };
        Some(chose)
    }

    fn take(&self, row: &Row, listed: Option<&BranchList>) -> Option<BranchChoice> {
        match row {
            Row::Branch(name) => {
                branches(listed).iter().find(|branch| branch.name == *name).cloned().map(BranchChoice::Branch)
            }
            Row::Create => Some(BranchChoice::Create(self.new_name())),
        }
    }

    /// A hyphen for each run of spaces, which Git refuses in a name.
    fn new_name(&self) -> String {
        let value = self.input.value();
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

    fn at(&self, rows: &[Row]) -> Option<usize> {
        let on = self.cursor.as_ref().and_then(|cursor| rows.iter().position(|row| row == cursor));
        on.or((!rows.is_empty()).then_some(0))
    }

    pub fn draw(&mut self, app: &App, listed: Option<&BranchList>) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
        self.input.in_theme(&theme);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let title = if self.base { "Base branch" } else { "Branch" };
        self.title.set_text(cut_end(app, title, inside));
        self.keys.set_text(self.named.row(app, KEYS.to_vec(), usize::from(width)));
        let rows = self.rows_of(listed);
        let at = self.at(&rows);
        self.cursor = at.map(|at| rows[at].clone());
        self.rows.clear();
        // A blank row apart from the row typed in.
        self.rows.add(&View::new(app).height(1));
        let said = match listed {
            None => Some(("Loading branches...", theme.muted)),
            Some(BranchList::Unsaid { reason }) => Some((reason.as_str(), theme.error)),
            Some(BranchList::Listed { .. }) if rows.is_empty() => Some(("No branches found.", theme.muted)),
            Some(BranchList::Listed { .. }) => None,
        };
        if let Some((said, color)) = said {
            let said = Text::new(app, cut_end(app, &one_line(app, said), inside)).fg(color).padding_x(1);
            self.rows.add(&said.wrap(WrapMode::None));
            if rows.is_empty() {
                return;
            }
        }
        // The row typed in, the blank row apart from it, and the keys.
        let room = usize::from(height).saturating_sub(2 + self.named.rows());
        let shown = self.window.show(rows.len(), room, at.map(|at| (rows[at].clone(), at..at + 1)));
        let all = branches(listed);
        for row in &rows[shown] {
            let on_cursor = Some(row) == self.cursor.as_ref();
            let view = View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).overflow(Overflow::Hidden);
            if on_cursor {
                view.bg(theme.highlight_bg);
            }
            let mark = if on_cursor { "› " } else { "  " };
            let (name, badge) = match row {
                Row::Branch(name) => {
                    let branch = all.iter().find(|branch| branch.name == *name);
                    (one_line(app, name), branch.and_then(badge).unwrap_or_default())
                }
                Row::Create => (format!("Create new branch \"{}\"", one_line(app, &self.new_name())), ""),
            };
            let beside = if badge.is_empty() { 0 } else { columns(app, badge) + 2 };
            let name = cut_end(app, &name, inside.saturating_sub(columns(app, mark) + beside));
            view.add(&Text::new(app, format!("{mark}{name}")).wrap(WrapMode::None));
            if !badge.is_empty() {
                view.add(&Text::new(app, badge).fg(theme.muted).shrink(0.0).wrap(WrapMode::None));
            }
            self.window.row(&view, row.clone());
            self.rows.add(&view);
        }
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
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, among the branches", self.named.all())
    }

    fn opened_by(&self) -> Option<Command> {
        Some(Command::Branch)
    }

    fn about_the_thread(&self) -> bool {
        true
    }

    fn hide(&mut self) {
        self.view.visible(false);
    }

    fn shown(&mut self, _: &App, around: &mut dyn DialogSurroundings) {
        let model = around.model();
        let new = model.unsent().new_thread();
        let chosen = match (new.worktree, model.head(&new.folder)) {
            (true, _) => model.new_base(),
            (false, Some(GitStanding::At(Head::Branch(branch)))) => Some(branch),
            (false, _) => None,
        };
        self.show(new.worktree, chosen);
        self.drawn = None;
        let on = model.on();
        around.daemons().ask_branches(on, new.folder.clone());
    }

    fn key(&mut self, _: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let Some(chose) = BranchPicker::key(self, key, listed(&around.model()).as_ref(), back) else {
            return DialogOutcome::Passed;
        };
        match chose {
            None => return DialogOutcome::Took,
            Some(BranchChoice::Back) => return DialogOutcome::Close,
            Some(BranchChoice::Branch(branch)) if self.base => start_from(around, branch.name),
            Some(BranchChoice::Branch(branch)) => {
                self.switching.extend(switch(around, branch.name, false));
            }
            Some(BranchChoice::Create(name)) => self.switching.extend(switch(around, name, true)),
        }
        DialogOutcome::Took
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        self.cursor = Some(self.window.pointed(row)?);
        Some(PointerAction::enter())
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        BranchPicker::draw(self, app, listed(&around.model()).as_ref());
    }

    fn feature(&self) -> Option<&dyn Feature> {
        Some(self)
    }

    fn feature_mut(&mut self) -> Option<&mut dyn Feature> {
        Some(self)
    }
}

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

    /// The branches listed of the folder it chooses in, drawn again while it shows.
    fn refresh(&mut self, _: &App, cx: &mut dyn Context) -> bool {
        let model = cx.model();
        if !model.has_keys() {
            return false;
        }
        let folder = folder(&model);
        let listed = folder.as_deref().and_then(|folder| model.branches(folder));
        let from = Some((model.on(), folder, listed));
        if self.drawn == from {
            return false;
        }
        self.drawn = from;
        true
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
