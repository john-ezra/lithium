//! Edits made outside the message box leave everything the user was writing there in place.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Ask, Feature, Model};
use crate::frame::Room;
use crate::keys_line::KeysLine;
use crate::theme::Themed;
use crate::window::Window;
use lithium_client::asking;
use lithium_client::data::{Goal, GoalStatus, ItemId};
use lithium_client::goal::{self, Row};
use lithium_client::keys::{Command, Hint};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::new_thread::NewThread;
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::sync::Arc;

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
            Some(Target::Goal(_, Some(goal))) => goal::objective(goal),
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

    fn goal(&self) -> Option<&Goal> {
        match &self.target {
            Some(Target::Goal(_, goal)) => goal.as_ref(),
            _ => None,
        }
    }

    fn status(&self) -> Option<GoalStatus> {
        self.goal().map(|goal| goal.status)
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
            return Err(asking::THREAD_CHANGED);
        }
        let input = self.input.value();
        if let Some(Target::Title(thread, title)) = &self.target {
            return Ok(asking::retitled(title, &input)?.map(|title| Ask::Rename { thread: *thread, title }));
        }
        let turn = model.thread_shown().and_then(|thread| thread.running_turn);
        if turn.is_some() && turn != self.turn {
            return Err(goal::TURN_STARTED);
        }
        let text = goal::command(self.row, self.goal(), &input)?;
        Ok(text.map(|text| Ask::Directive { command: Command::Goal, from_box: false, thread: model.shown(), text }))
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
        let heading = if self.command == Command::Goal { goal::HERE } else { "Here, in Rename" };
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
            (self.command == Command::Goal).then(|| goal::refused(around.daemons().refused_action(page))).flatten();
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
            self.select(app, self.row.up());
        } else if self.status().is_some() && (key.matches("down") || key.matches("tab")) {
            self.select(app, self.row.down());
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
        let rename = self.command == Command::RenameCurrent;
        self.title.set_text(if rename { "Rename thread" } else { goal::title(status) });
        let mark = |row| if self.row == row { "› " } else { "  " };
        self.mark.set_text(mark(Row::Input)).fg(theme.foreground);
        for (row, label) in [(Row::Toggle, &self.toggle), (Row::Clear, &self.clear)] {
            let color = if self.row == row { theme.foreground } else { theme.muted };
            label.visible(status.is_some()).fg(color).set_text(format!("{}{}", mark(row), row.named(status)));
        }
        self.turn = around.thread().and_then(|thread| thread.running_turn);
        let stops = !rename && self.row.stops(status, self.turn.is_some());
        let warning = stops.then_some(goal::STOPS);
        let notice = self.error.as_deref().into_iter().chain(warning).collect::<Vec<_>>().join("\n");
        self.notice.fg(theme.warning).visible(!notice.is_empty()).set_text(notice);
        let save = if rename { "rename" } else { self.row.enter(status) };
        let mut hints = vec![Hint::own("enter", save), Hint::own("esc", "cancel")];
        if status.is_some() {
            hints.push(Hint::own("↑↓", "action"));
        }
        self.keys.set_text(self.named.row(app, hints, usize::from(self.room.width())));
    }
}
