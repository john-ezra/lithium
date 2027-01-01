//! A project's workflows, as the client library shows them ([`lithium_client::settings::workflows`]), drawn in
//! Settings.

use super::environment::asking;
use super::{Act, Context, Line, Settings, SettingsValues, TerminalFit, Ticket};
use crate::fit::{pre_wrapped, printable};
use lithium_client::settings::workflows::{Step, WorkflowRow};
use opentui::prelude::App;

pub(super) type Workflows = lithium_client::settings::workflows::Workflows<Ticket>;

/// The row under the cursor, where it is one of the page's.
pub(super) fn row_of(cursor: Option<Act>) -> Option<WorkflowRow> {
    match cursor {
        Some(Act::Workflow(row)) => Some(row),
        _ => None,
    }
}

impl Settings {
    pub(super) fn close_workflows(&mut self, cx: &mut dyn Context) {
        if let Some(page) = self.workflows.take() {
            if let Some(ticket) = page.pending() {
                cx.stop_hearing(ticket);
            }
            self.return_to(Act::Workflow(WorkflowRow::Open(page.project())));
        }
    }

    pub(super) fn workflow(&mut self, row: WorkflowRow, cx: &mut dyn Context) {
        if let WorkflowRow::Open(at) = row {
            self.forward(Act::Workflow(row));
            self.workflows = Some(Workflows::new(at));
        }
        let Some(page) = &mut self.workflows else { return };
        let mut cursor = row_of(self.cursor);
        let step = page.step(row, &mut cursor);
        self.cursor = cursor.map(Act::Workflow);
        match step {
            Step::Send(ask) => match cx.daemons().project_workflows(page.project(), ask) {
                Ok(ticket) => {
                    page.sent(ticket);
                    cx.hear(ticket);
                    self.window.to_first();
                }
                Err(_) => self.tell("Cannot reach this machine."),
            },
            Step::Anew => self.window.to_first(),
            Step::Done => {}
            Step::Close => self.close_workflows(cx),
            Step::Said(why) => self.tell(&why),
        }
    }

    /// Whether the answer was the page's.
    pub(super) fn heard_workflows(&mut self, app: &App, ticket: Ticket, answer: &super::Answer) -> bool {
        let Some(page) = self.workflows.as_mut().filter(|page| page.waiting_for(ticket)) else { return false };
        let mut cursor = row_of(self.cursor);
        self.said = page.heard(super::updates::answered(answer), &TerminalFit { app, inside: 0 }, &mut cursor);
        self.cursor = cursor.map(Act::Workflow);
        self.window.to_first();
        true
    }
}

pub(super) fn lines(page: &Workflows, app: &App, held: &SettingsValues, width: usize) -> Vec<Line> {
    if let Some(script) = page.reading() {
        let script = printable(&script);
        return script.split('\n').flat_map(|line| pre_wrapped(app, line, width)).map(Line::Said).collect();
    }
    match page.asking() {
        Some(rows) => asking(app, width, rows),
        None => page.lines(&held.projects, &TerminalFit { app, inside: width }),
    }
}
