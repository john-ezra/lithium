//! Edits made outside the message box leave everything the user was writing there in place.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Ask, Feature, Model};
use crate::frame::Room;
use crate::keys_line::KeysLine;
use crate::theme::Themed;
use crate::window::Window;
use lithium_client::data::{Goal, GoalStatus, ItemId};
use lithium_client::keys::{Command, Hint};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::new_thread::NewThread;
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::sync::Arc;

pub fn refused_goal(text: Option<&str>) -> Option<&str> {
    let objective = text?.strip_prefix("/goal ")?;
    (!matches!(objective.to_lowercase().as_str(), "pause" | "resume" | "clear" | "edit")).then_some(objective)
}

#[derive(PartialEq)]
enum Target {
    New(Machine, Arc<NewThread>),
    Title(ThreadAt, String),
    Goal(ThreadAt, Option<Goal>),
}

impl Target {
    fn read(command: Command, model: &Model) -> Option<Self> {
        let Some(id) = model.shown() else {
            return (command == Command::Goal).then(|| Self::New(model.on(), model.unsent().new_thread()));
        };
        let thread = model.thread(id)?;
        Some(if command == Command::RenameCurrent {
            Self::Title(id, thread.title().into_owned())
        } else {
            Self::Goal(id, thread.goal.clone())
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Row {
    Input,
    Toggle,
    Clear,
}

pub struct ThreadEdit {
    command: Command,
    target: Option<Target>,
    row: Row,
    turn: Option<ItemId>,
    view: View,
    title: Text,
    mark: Text,
    input: Input,
    toggle: Text,
    clear: Text,
    notice: Text,
    error: Option<String>,
    keys: Text,
    named: KeysLine,
    rows: Window<Row>,
    room: Room,
}

impl ThreadEdit {
    fn initial_text(&self) -> String {
        match &self.target {
            Some(Target::Title(_, title)) => title.clone(),
            Some(Target::Goal(_, Some(goal))) => goal.objective.replace(['\r', '\n'], " "),
            _ => String::new(),
        }
    }

    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks, command: Command) -> Self {
        let title = Text::new(app, "");
        let mark = Text::new(app, "").shrink(0.0);
        let input = Input::new(app).grow(1.0);
        let line = View::new(app).row().padding_x(1).overflow(Overflow::Hidden).child(&mark).child(&input);
        let label = || Text::new(app, "").padding_x(1);
        let (toggle, clear, notice) = (label(), label(), label());
        let body = View::new(app).column().child(&line).child(&toggle).child(&clear).child(&notice);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let view = dialog::content(app, &title, None, &body, &keys);
        named.clicked_in(&keys);
        let rows = Window::new(clicks);
        rows.row(&line, Row::Input);
        rows.row(&toggle, Row::Toggle);
        rows.row(&clear, Row::Clear);
        Self {
            command,
            target: None,
            row: Row::Input,
            turn: None,
            view,
            title,
            mark,
            input,
            toggle,
            clear,
            notice,
            error: None,
            keys,
            named,
            rows,
            room: room.clone(),
        }
    }

    fn status(&self) -> Option<GoalStatus> {
        match &self.target {
            Some(Target::Goal(_, Some(goal))) => Some(goal.status),
            _ => None,
        }
    }

    fn select(&mut self, app: &App, row: Row) {
        self.row = row;
        self.error = None;
        if row == Row::Input {
            self.input.focus();
        } else {
            app.blur();
        }
    }

    fn submit(&self, model: &Model) -> Result<Option<Ask>, &'static str> {
        if let Some(reason) = crate::slash::reason(self.command, model) {
            return Err(reason);
        }
        if self.target.is_none() || self.target != Target::read(self.command, model) {
            return Err("The thread changed. Reopen this action to review it.");
        }
        let input = self.input.value();
        let text = input.trim();
        if let Some(Target::Title(thread, title)) = &self.target {
            if text.is_empty() {
                return Err("Enter a thread title.");
            }
            return Ok((text != title).then(|| Ask::Rename { thread: *thread, title: text.to_owned() }));
        }
        let turn = model.thread_shown().and_then(|thread| thread.running_turn);
        if turn.is_some() && turn != self.turn {
            return Err("A new turn started. Review the action before continuing.");
        }
        let argument = match self.row {
            Row::Toggle if self.status() == Some(GoalStatus::Active) => "pause",
            Row::Toggle => "resume",
            Row::Clear => "clear",
            Row::Input => {
                match text.to_lowercase().as_str() {
                    "" => return Err("Enter a goal."),
                    "pause" | "resume" | "clear" | "edit" => {
                        return Err("That word is a goal command. Enter an objective.");
                    }
                    _ => {}
                }
                if let Some(Target::Goal(_, Some(goal))) = &self.target
                    && text == goal.objective.replace(['\r', '\n'], " ").trim()
                {
                    return Ok(None);
                }
                text
            }
        };
        Ok(Some(Ask::Directive {
            command: Command::Goal,
            from_box: false,
            thread: model.shown(),
            text: format!("/goal {argument}"),
        }))
    }
}

impl Feature for ThreadEdit {}

impl Dialog for ThreadEdit {
    fn has_input(&self) -> bool {
        self.input.value() != self.initial_text()
    }

    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        let heading = if self.command == Command::Goal { "Here, in Goal" } else { "Here, in Rename" };
        (heading, self.named.all())
    }

    fn about_the_thread(&self) -> bool {
        true
    }

    fn opened_by(&self) -> Option<Command> {
        Some(self.command)
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        self.target = Target::read(self.command, &around.model());
        let text = self.initial_text();
        let page = around.model().page();
        let retry =
            (self.command == Command::Goal).then(|| refused_goal(around.daemons().refused_action(page))).flatten();
        let text = retry.map(str::to_owned).unwrap_or(text);
        self.view.visible(true);
        self.input.set_value(text);
        self.select(app, Row::Input);
        if self.command == Command::RenameCurrent {
            self.input.perform(EditorAction::SelectAll);
        }
        self.draw(app, around);
    }

    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        if back || key.matches("escape") {
            return DialogOutcome::Close;
        }
        self.error = None;
        if key.matches("enter") {
            if key.kind != KeyEventKind::Repeat {
                if matches!(self.target, Some(Target::New(..)))
                    && let Some(why) = around.start_waits(app)
                {
                    self.error = Some(why);
                    return DialogOutcome::Took;
                }
                let result = self.submit(&around.model());
                match result {
                    Ok(ask) => {
                        if let Some(ask) = ask {
                            around.queue(ask);
                        }
                        return DialogOutcome::Close;
                    }
                    Err(error) => self.error = Some(error.to_owned()),
                }
            }
        } else if self.status().is_some() && (key.matches("up") || key.matches("shift+tab")) {
            self.select(app, if self.row == Row::Clear { Row::Toggle } else { Row::Input });
        } else if self.status().is_some() && (key.matches("down") || key.matches("tab")) {
            self.select(app, if self.row == Row::Input { Row::Toggle } else { Row::Clear });
        } else if self.row == Row::Input {
            return DialogOutcome::Passed;
        }
        DialogOutcome::Took
    }

    fn point(&mut self, app: &App, row: RowClick) -> Option<PointerAction> {
        self.select(app, self.rows.pointed(row)?);
        Some(PointerAction::Marked)
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
        self.input.in_theme(&theme);
        let status = self.status();
        let active = status == Some(GoalStatus::Active);
        let rename = self.command == Command::RenameCurrent;
        self.title.set_text(match status {
            None if rename => "Rename thread",
            None => "Set goal",
            Some(GoalStatus::Active) => "Goal · Active",
            Some(GoalStatus::Paused) => "Goal · Paused",
            Some(GoalStatus::Blocked) => "Goal · Blocked",
            Some(GoalStatus::UsageLimited) => "Goal · Usage limit reached",
            Some(GoalStatus::BudgetLimited) => "Goal · Token budget reached",
            Some(GoalStatus::Complete) => "Goal · Complete",
        });
        let mark = |row| if self.row == row { "› " } else { "  " };
        self.mark.set_text(mark(Row::Input)).fg(theme.foreground);
        let toggle = if active { "Pause" } else { "Resume" };
        for (row, label, name) in [(Row::Toggle, &self.toggle, toggle), (Row::Clear, &self.clear, "Clear")] {
            let color = if self.row == row { theme.foreground } else { theme.muted };
            label.visible(status.is_some()).fg(color).set_text(format!("{}{name} goal", mark(row)));
        }
        self.turn = around.thread().and_then(|thread| thread.running_turn);
        let stops = !rename && self.turn.is_some() && (self.row == Row::Input || self.row == Row::Toggle || active);
        let warning = stops.then_some("This will stop the running turn.");
        let notice = self.error.as_deref().into_iter().chain(warning).collect::<Vec<_>>().join("\n");
        self.notice.fg(theme.warning).visible(!notice.is_empty()).set_text(notice);
        let save = match self.row {
            Row::Input if rename => "rename",
            Row::Input if status.is_some() => "save goal",
            Row::Input => "set goal",
            Row::Toggle if active => "pause",
            Row::Toggle => "resume",
            Row::Clear => "clear goal",
        };
        let mut hints = vec![Hint::own("enter", save), Hint::own("esc", "cancel")];
        if status.is_some() {
            hints.push(Hint::own("↑↓", "action"));
        }
        self.keys.set_text(self.named.row(app, hints, usize::from(self.room.width())));
    }
}
