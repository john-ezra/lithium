//! The branch picker as the terminal draws it. What it lists and what a choice takes are the client library's, in
//! [`lithium_client::branches`]; this holds what is typed, draws the rows, and asks for what was chosen.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Context, Feature, Model};
use crate::fit::{columns, cut_end, one_line, shown_reason};
use crate::frame::Room;
use crate::keys_line::KeysLine;
use crate::theme::Themed;
use crate::window::Window;
use lithium_client::branches::{self, ASKS, Branches, Chosen, Row, Said};
use lithium_client::daemons::Ticket;
use lithium_client::data::BranchList;
use lithium_client::keys::{Command, DialogKind, Hint};
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::response::git::GitResponse;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::collections::HashMap;

pub struct BranchPicker {
    pub view: View,
    title: Text,
    input: Input,
    rows: View,
    keys: Text,
    pub named: KeysLine,
    picking: Branches,
    window: Window<Row>,
    room: Room,
    /// Each switch asked for and not yet answered, by its ticket, with the folder it moves. Heard after the picker is put
    /// away, as an answer comes then, and the page may since have moved to another folder and switched that too.
    switching: HashMap<Ticket, String>,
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
        let (picking, room, switching) = (Branches::default(), room.clone(), HashMap::new());
        Self { view, title, input, rows, keys, named, picking, window, room, switching }
    }

    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.input.on_change(move |cx, _| typed(cx));
    }

    pub fn typed(&mut self) {
        self.picking.typed(&self.input.value());
        self.window.to_first();
    }

    pub fn draw(&mut self, app: &App, listed: Option<&BranchList>) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
        self.input.in_theme(&theme);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        self.title.set_text(cut_end(app, self.picking.title(), inside));
        self.keys.set_text(self.named.row(app, self.picking.hints(), usize::from(width)));
        let rows = self.picking.rows(listed);
        let at = self.picking.at(&rows);
        if let Some(at) = at {
            self.picking.point(rows[at].clone());
        }
        self.rows.clear();
        // A blank row apart from the row typed in.
        self.rows.add(&View::new(app).height(1));
        if let Some(said) = self.picking.said(listed) {
            let color = if matches!(said, Said::Unsaid(_)) { theme.error } else { theme.muted };
            let said = Text::new(app, cut_end(app, &one_line(app, said.words()), inside)).fg(color).padding_x(1);
            self.rows.add(&said.wrap(WrapMode::None));
            if rows.is_empty() {
                return;
            }
        }
        // The row typed in, the blank row apart from it, and the keys.
        let room = usize::from(height).saturating_sub(2 + self.named.rows());
        let shown = self.window.show(rows.len(), room, at.map(|at| (rows[at].clone(), at..at + 1)));
        for (number, row) in rows[shown.clone()].iter().enumerate() {
            let on_cursor = Some(shown.start + number) == at;
            let view = View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).overflow(Overflow::Hidden);
            if on_cursor {
                view.bg(theme.highlight_bg);
            }
            let mark = if on_cursor { "› " } else { "  " };
            let (name, badge) = self.picking.named(row, listed);
            let badge = badge.unwrap_or_default();
            let beside = if badge.is_empty() { 0 } else { columns(app, badge) + 2 };
            let name = cut_end(app, &one_line(app, &name), inside.saturating_sub(columns(app, mark) + beside));
            view.add(&Text::new(app, format!("{mark}{name}")).wrap(WrapMode::None));
            if !badge.is_empty() {
                view.add(&Text::new(app, badge).fg(theme.muted).shrink(0.0).wrap(WrapMode::None));
            }
            self.window.row(&view, row.clone());
            self.rows.add(&view);
        }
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

    fn shown(&mut self, _: &App, around: &mut dyn DialogSurroundings) {
        let model = around.model();
        self.picking = Branches::open(&model);
        self.input.set_value("");
        self.window.to_first();
        self.view.visible(true);
        self.input.focus();
        let (on, folder) = (model.on(), model.unsent().new_thread().folder.clone());
        around.daemons().ask_branches(on, folder);
    }

    fn key(&mut self, _: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let listed = branches::listed(&around.model());
        let listed = listed.as_ref();
        match () {
            () if key.matches("escape") || back => return DialogOutcome::Close,
            () if key.matches("up") => self.picking.step(listed, false),
            () if key.matches("down") => self.picking.step(listed, true),
            () if key.matches("enter") => match self.picking.choose(listed) {
                Some(Chosen::Base(branch)) => start_from(around, branch),
                Some(Chosen::Switch { branch, create }) => self.switching.extend(switch(around, branch, create)),
                None => {}
            },
            () => return DialogOutcome::Passed,
        }
        DialogOutcome::Took
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        self.picking.point(self.window.pointed(row)?);
        Some(PointerAction::enter())
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        BranchPicker::draw(self, app, branches::listed(&around.model()).as_ref());
    }
}

/// It has no `refresh`: what it draws, its cursor's row included, is read as it draws, and the screen draws the dialog
/// on top again whenever anything in the library moves.
impl Feature for BranchPicker {
    fn available(&self, _: &App, _: Command, model: &Model) -> bool {
        branches::available(model)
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
        if !branches::still_shows(&model, machine, &switched) {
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
    let folder = branches::folder(&model)?;
    let on = model.on();
    let ticket = cx.daemons().switch(on, folder.clone(), branch, create).ok()?;
    cx.hear(ticket);
    Some((ticket, folder))
}
