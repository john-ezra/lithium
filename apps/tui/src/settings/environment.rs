//! A project's environment, as the client library edits it ([`lithium_client::settings::environment`]), drawn in
//! Settings: a single draft for the project, with exceptions on the checkout being edited. Secrets go directly to the
//! saved destination and never enter the draft.

#[cfg(test)]
mod tests;

use super::{Act, Context, Line, Machine, Mark, Settings, SettingsValues, TerminalFit, Ticket};
use crate::fit::{columns, cut_start, one_line, wrapped};
use crate::keys::press;
pub use lithium_client::settings::environment::Edit;
use lithium_client::settings::environment::{InputRow, Operation, Step};
use opentui::input::KeyEvent;
use opentui::prelude::App;

pub(super) type Environment = lithium_client::settings::environment::Environment<Ticket>;

/// The row under the cursor, where it is one of the environment's.
fn edit_of(cursor: Option<Act>) -> Option<Edit> {
    match cursor {
        Some(Act::Environment(edit)) => Some(edit),
        _ => None,
    }
}

/// Whether the links the environment needs are up: to this machine's daemon, and to the checkout's.
fn up(editor: &Environment, cx: &mut dyn Context) -> bool {
    let machine = editor.target().machine;
    cx.model().up(Machine::HERE) && cx.model().up(machine) && cx.daemons().machines().has(machine)
}

impl Settings {
    pub(super) fn close_environment(&mut self, cx: &mut dyn Context) {
        if let Some(editor) = self.environment.take() {
            if let Some(ticket) = editor.pending() {
                cx.stop_hearing(ticket);
            }
            self.return_to(Act::Environment(Edit::Open(editor.opened())));
        }
    }

    pub(super) fn edit_environment(&mut self, edit: Edit, cx: &mut dyn Context) {
        if let Edit::Open(target) = edit {
            let opened = self.environment.as_ref().map_or(target, Environment::opened);
            if self.environment.is_none() {
                self.forward(Act::Environment(edit));
            } else {
                self.window.to_first();
            }
            self.cursor = Some(Act::Environment(Edit::Refresh));
            let machine = match target.machine {
                Machine::HERE => cx.daemons().machines_listed().and_then(|group| group.local_name.clone()),
                machine => Some(cx.model().machine_name(machine)),
            };
            self.environment = Some(Environment::new(opened, target, machine));
        }
        let Some(editor) = &mut self.environment else { return };
        let listed = cx.daemons().machines().has(editor.target().machine);
        let up = up(editor, cx);
        let mut cursor = edit_of(self.cursor);
        let before = cursor;
        let step = editor.step(edit, listed, up, &mut cursor);
        if cursor != before {
            self.cursor = cursor.map(Act::Environment);
        }
        match step {
            Step::Send(action) => {
                let operation = Operation::of(&action);
                let machine = cx.daemons().machines().paired_name(editor.target().machine);
                let ticket = cx.daemons().project_environment(machine, editor.target().id, action);
                editor.sent(ticket, operation);
                cx.hear(ticket);
            }
            Step::Anew => self.window.to_first(),
            Step::Done => {}
            Step::Close => self.close_environment(cx),
            Step::Said(why) => self.tell(why),
        }
    }

    /// What is typed goes, with a word why, where a link the environment needs dropped.
    pub(super) fn environment_lost(&mut self, cx: &mut dyn Context) -> bool {
        let Some(editor) = &mut self.environment else { return false };
        let up = up(editor, cx);
        editor.lost(up)
    }
}

pub(super) fn key(editor: &mut Environment, key: &KeyEvent, back: bool, cursor: Option<Act>) -> Option<Edit> {
    editor.key(&press(key), back, edit_of(cursor))
}

pub(super) fn heard(editor: &mut Environment, app: &App, answer: super::Answer) -> Option<String> {
    editor.heard(super::updates::answered(&answer), &TerminalFit { app, inside: 0 })
}

pub(super) fn title(editor: &Environment, app: &App, held: &SettingsValues) -> String {
    editor.title(&held.projects, &TerminalFit { app, inside: 0 })
}

pub(super) fn hints(editor: &Environment, cursor: Option<Act>) -> Vec<lithium_client::keys::Hint> {
    editor.hints(edit_of(cursor))
}

/// The rows, each name cut from its start to half the width, and the whole of a file's name and what is said of it
/// over the lines it takes where the cursor is on it and it does not fit.
pub(super) fn lines(
    editor: &Environment,
    app: &App,
    held: &SettingsValues,
    width: usize,
    cursor: Option<Act>,
) -> Vec<Line> {
    let fit = TerminalFit { app, inside: width };
    if let Some(rows) = editor.asking() {
        return asking(app, width, rows);
    }
    let mut lines = Vec::new();
    for line in editor.lines::<Act>(&held.projects, &fit) {
        let Line::Choice { mark, name, said, chosen } = line else {
            lines.push(line);
            continue;
        };
        if let Mark::Act(act @ Act::Environment(Edit::File(_))) = mark
            && cursor == Some(act)
            && (columns(app, &name) > width / 2 || columns(app, &said) + 6 > width / 2)
        {
            let full = one_line(app, &format!("{name} · {said}"));
            lines.extend(wrapped(app, &full, width).into_iter().map(Line::Said));
        }
        let name = cut_start(app, &name, (width / 2).max(16));
        lines.push(Line::Choice { mark, name, said, chosen });
    }
    lines
}

/// What is asked to be typed, the field marked where typing goes on.
pub(super) fn asking(app: &App, width: usize, rows: Vec<InputRow>) -> Vec<Line> {
    let field = |text: &str| Line::Said(cut_start(app, &format!("{}▏", one_line(app, text)), width));
    let mut lines = Vec::new();
    for row in rows {
        match row {
            InputRow::Heading(heading) => lines.push(Line::Heading(one_line(app, &heading))),
            InputRow::Named(named) => lines.push(Line::Said(cut_start(app, &one_line(app, &named), width))),
            InputRow::Help(help) => lines.extend(wrapped(app, &help, width).into_iter().map(Line::Said)),
            InputRow::Field { typed: "", placeholder: Some(placeholder) } => {
                lines.push(Line::Said(format!("▏{placeholder}")));
            }
            InputRow::Field { typed, .. } => lines.push(field(typed)),
            InputRow::Value(value) => {
                lines.push(Line::Said(format!("Value   {}▏", value.masked(width.saturating_sub(9)))));
            }
            InputRow::Gap => lines.push(Line::Said(String::new())),
        }
    }
    lines
}
