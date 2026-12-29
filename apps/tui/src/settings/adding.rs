//! Adding a project to another machine, as the client library's page has it ([`lithium_client::settings::adding`]),
//! drawn in Settings. It outlives Settings while the machine works.

use super::environment::asking;
use super::{
    Act, Answer, Ask, Context, DialogSurroundings, Line, Machine, Mark, SaidIn, Section, Settings, TerminalFit,
};
use super::{ProjectAt, Ticket, updates};
use crate::fit::cut_start;
use lithium_client::data::EnvironmentAction;
use lithium_client::machine::FolderAt;
pub use lithium_client::settings::adding::Add;
use lithium_client::settings::adding::{Adding, Step};
use opentui::prelude::App;

pub(super) type Kept = lithium_client::settings::adding::Kept<Ticket>;

/// The row under the cursor, where it is one of the page's.
pub(super) fn add_of(cursor: Option<Act>) -> Option<Add> {
    match cursor {
        Some(Act::Adding(add)) => Some(add),
        _ => None,
    }
}

impl Settings {
    /// Settings opens at the page, which goes back to the project's own.
    pub fn open_adding(&mut self, app: &App, project: ProjectAt, cx: &mut dyn DialogSurroundings) {
        self.open(Section::Projects, false);
        self.enter(Section::Projects);
        self.cursor = Some(Act::Adding(Add::Open(project)));
        self.add(app, Add::Open(project), cx);
    }

    pub(super) fn add(&mut self, app: &App, add: Add, cx: &mut dyn DialogSurroundings) {
        if let Add::Open(project) = add {
            if let Err(why) = self.adding.open(project, &cx.held(app, project.machine).projects) {
                return self.tell(&why);
            }
            self.forward(Act::Adding(add));
        }
        let Some(page) = self.adding.page_mut() else { return };
        let mut cursor = add_of(self.cursor);
        let before = cursor;
        let step = page.step(add, &mut cursor);
        if cursor != before {
            self.cursor = cursor.map(Act::Adding);
        }
        match step {
            Step::Inspect(from) => {
                let machine = cx.daemons().machines().paired_name(from.machine);
                let ticket = cx.daemons().project_environment(machine, from.id, EnvironmentAction::Inspect);
                page.sent(ticket);
                cx.hear(ticket);
            }
            Step::Send(machine, asked) => match cx.daemons().add_checkout(machine, *asked) {
                Ok(ticket) => {
                    page.sent(ticket);
                    cx.hear(ticket);
                    self.window.to_first();
                }
                Err(_) => self.tell("Cannot reach this machine."),
            },
            Step::Stop(machine, folder) => {
                if !cx.daemons().stop_checkout(machine, folder) {
                    self.tell("Cannot reach this machine.");
                }
            }
            Step::Start(at) => {
                cx.close();
                let moves = cx.model().run_on().contains(&at);
                let FolderAt { machine, folder } = at;
                cx.queue(match moves {
                    true => Ask::MoveNew { machine, folder },
                    false => Ask::New { machine, folder, text: None },
                });
            }
            Step::Anew => self.window.to_first(),
            Step::Done => {}
            Step::Close => self.close_adding(cx),
            Step::Said(why) => self.tell(why),
        }
    }

    pub(super) fn close_adding(&mut self, cx: &mut dyn Context) {
        let Some((from, unheard)) = self.adding.close() else { return };
        if let Some(ticket) = unheard {
            cx.stop_hearing(ticket);
        }
        self.return_to(Act::Adding(Add::Open(from)));
    }

    /// Whether the answer was the page's, or that of the one kept.
    pub(super) fn heard_adding(
        &mut self,
        app: &App,
        ticket: Ticket,
        machine: Machine,
        answer: &Answer,
        cx: &mut dyn Context,
    ) -> bool {
        if !self.adding.waiting_for(ticket) {
            return false;
        }
        let mut cursor = add_of(self.cursor);
        let before = cursor;
        let fit = TerminalFit { app, inside: 0 };
        let outcome = self.adding.heard(updates::answered(answer), &fit, &mut cursor);
        if cursor != before {
            self.cursor = cursor.map(Act::Adding);
            self.window.to_first();
        }
        if self.adding.waiting_for(ticket) {
            cx.keep_hearing(ticket, machine);
        }
        if let Some(said) = outcome {
            cx.queue(Ask::Say(SaidIn::Settings, said));
        }
        true
    }
}

/// The page's rows, a file's name or a folder cut from its start to half the width.
pub(super) fn lines(page: &Adding<Ticket>, app: &App, width: usize) -> Vec<Line> {
    if let Some(rows) = page.asking() {
        return asking(app, width, rows);
    }
    let cut = |line| match line {
        Line::Choice { mark: mark @ Mark::Act(Act::Adding(Add::Folder | Add::File(_))), name, said, chosen } => {
            Line::Choice { mark, name: cut_start(app, &name, (width / 2).max(16)), said, chosen }
        }
        line => line,
    };
    page.lines(&TerminalFit { app, inside: width }).into_iter().map(cut).collect()
}
