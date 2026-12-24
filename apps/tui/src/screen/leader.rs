//! Only showing the available second keys waits, never accepting one.

use super::*;
use crate::fit::columns;
use crate::keys::{event, press};
use crate::keys_line::{Line, NamedKeys, stacked};
use lithium_client::keys::{Key, Shown as _};
use lithium_client::search::capitalized;
use opentui::style::Stylize;

const PAUSE: Duration = Duration::from_millis(200);

#[derive(PartialEq, Eq)]
struct Choice {
    next: Key,
    binding: Key,
    command: Option<Command>,
    title: String,
}

struct Pending {
    leader: Key,
    from_commands: bool,
    target: palette::SearchTarget,
    choices: Vec<Choice>,
    timer: Option<TimerId>,
    focus: Option<AnyWidget>,
    page: usize,
}

pub(super) struct Guide {
    popup: dialog::Layer,
    heading: Text,
    rows: Text,
    named: NamedKeys,
    pending: Option<Pending>,
}

impl Guide {
    pub(super) fn new(app: &App, clicks: &Clicks) -> Self {
        let popup = dialog::Layer::new(app, clicks, 106);
        let heading = Text::new(app, "").wrap(WrapMode::None).margin_edge(Edge::Bottom, 1);
        let rows = Text::new(app, "").wrap(WrapMode::None);
        let named = NamedKeys::new(clicks);
        named.clicked_in(&rows);
        popup.add(&View::new(app).column().child(&heading).child(&rows));
        app.root().add(&popup.view);
        Self { popup, heading, rows, named, pending: None }
    }

    pub(super) fn pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn visible(&self) -> bool {
        self.pending.as_ref().is_some_and(|pending| pending.timer.is_none())
    }

    pub(super) fn held_focus(&self, widget: &impl Widget) -> bool {
        self.pending.as_ref().and_then(|pending| pending.focus.as_ref()).is_some_and(|focus| focus.id() == widget.id())
    }

    pub(super) fn dismiss(&mut self, app: &App) {
        if let Some(pending) = self.pending.take() {
            if let Some(timer) = pending.timer {
                app.cancel_timer(timer);
            }
            self.popup.show(false);
            if let Some(focused) = pending.focus
                && app.focused().is_none()
            {
                app.focus(&focused);
            }
        }
    }

    pub(super) fn draw(&mut self, app: &App) {
        let Some(pending) = self.pending.as_mut().filter(|pending| pending.timer.is_none()) else { return };
        let (width, height) = app.size();
        self.popup.fit(app, width, height, dialog::Placement::Center);
        let width = usize::from(self.popup.room().width());
        let count = (width / 32).clamp(1, 3);
        let cell = width / count;
        let height = usize::from(height.saturating_sub(4)).max(1);
        let pages = pending.choices.len().div_ceil(count * height).max(1);
        pending.page %= pages;
        let page = pending.choices.chunks(count * height).nth(pending.page).unwrap_or_default();
        let rows = page.len().div_ceil(count);
        let theme = app.theme();
        let more = if pages > 1 { format!("tab {}/{}   ", pending.page + 1, pages) } else { String::new() };
        let controls = format!("{more}esc cancel");
        let mut title = pending.leader.to_string();
        if width >= title.len() + 15 + controls.len() {
            title.push_str("   Shortcuts");
        }
        let gap = width.saturating_sub(title.len() + controls.len()).max(1);
        self.heading.set_text(vec![
            title.fg(theme.foreground).bold(),
            format!("{}{controls}", " ".repeat(gap)).fg(theme.muted),
        ]);
        let key_widths: Vec<_> = page
            .chunks(rows.max(1))
            .map(|column| column.iter().map(|choice| choice.next.to_string().len()).max().unwrap_or_default())
            .collect();

        let mut lines = Vec::new();
        let mut clicks = Vec::new();
        for row in 0..rows {
            let mut spans = Vec::new();
            let mut keys = Vec::new();
            for (col, choice) in page.iter().skip(row).step_by(rows).enumerate() {
                let label = choice.next.to_string();
                let key = cut_end(app, &label, cell);
                let key_width = key_widths[col].min(cell);
                let room = cell.saturating_sub(key_width + 4);
                let title = cut_end(app, &choice.title, room);
                let gap = cell.saturating_sub(key_width + 2 + columns(app, &title));
                spans.push(format!("{key:>key_width$}").fg(theme.accent).bold());
                spans.push(format!("  {title}{}", " ".repeat(gap)).fg(theme.foreground));
                keys.push((col * cell..(col + 1) * cell, Click::Key(event(choice.next))));
            }
            lines.push(spans);
            clicks.push(Line::clickable(keys));
        }
        self.rows.set_text(stacked(lines));
        self.named.show(clicks);
        self.popup.show(true);
    }
}

impl Screen {
    pub(super) fn begin_leader(&mut self, app: &App, leader: Key) {
        // Contextual menus leave shortcuts to the selection underneath them.
        let from_commands = self.stack().dialog() == Some(DialogKind::Search)
            && self.seen(app).opened_by(DialogKind::Search) == Some(Command::Commands);
        if from_commands {
            self.put_away(app);
        }
        if self.stack().place() == CommandPlace::List {
            self.navigation.keep_list();
            if self.list.dismiss_actions() {
                self.marks.list(app);
            }
        }
        // A folder picker or a commit review can change its own hints in the same batch of input.
        self.flush(app);
        let choices = self.following(app, from_commands);
        let this = self.this.clone();
        let timer = app.set_timeout(PAUSE, move |cx| {
            if let Some(screen) = this.upgrade() {
                let mut screen = screen.borrow_mut();
                if let Some(pending) = &mut screen.guide.pending {
                    pending.timer = None;
                    pending.focus = cx.app().focused();
                    cx.app().blur();
                    screen.guide.draw(cx.app());
                }
            }
        });
        self.guide.pending = Some(Pending {
            leader,
            from_commands,
            target: self.search_target(app),
            choices,
            timer: Some(timer),
            focus: None,
            page: 0,
        });
    }

    pub(super) fn refresh_guide(&mut self, app: &App) {
        let current = self.search_target(app);
        let Some(pending) = &self.guide.pending else { return };
        let mut choices = self.following(app, pending.from_commands);
        let Some(pending) = &mut self.guide.pending else { return };
        choices.retain(|choice| choice.command.is_none_or(|cmd| pending.target.still_applies(cmd, &current)));
        if choices != pending.choices {
            pending.choices = choices;
            self.guide.draw(app);
        }
    }

    fn following(&self, app: &App, from_commands: bool) -> Vec<Choice> {
        let mut choices = Vec::new();
        let bindings = self.keys.borrow();
        let seen = self.seen(app);
        let closes = self.stack().dialog().and_then(|dialog| seen.opened_by(dialog));
        for (next, binding, command) in bindings.sequences() {
            let works = if self.controls.active() {
                command == Command::PaneMenu
                    && bindings.pressed(
                        &keys::Press::of(binding),
                        self.stack().place(),
                        |cmd| (cmd == command).then_some(true),
                        &self.context(),
                    ) == KeyResolution::Runs(command)
            } else {
                keys::key_runs(&bindings, binding, command, &seen)
            };
            if !works || choices.iter().any(|choice: &Choice| choice.next == next) {
                continue;
            }
            let title = match command {
                _ if closes == Some(command) || self.controls.active() => "Close",
                Command::Commands if from_commands => "Close commands",
                Command::Palette => "Search",
                Command::NewWithoutProject => "New without project",
                Command::Steps => "Messages and steps",
                _ => self.command_title(app, command),
            };
            choices.push(Choice { next, binding, command: Some(command), title: title.to_owned() });
        }
        if !self.controls.active() {
            for hint in self.keys_here().own {
                if let Some((binding, next)) = hint.local_sequence
                    && !choices.iter().any(|choice| choice.next == next)
                {
                    choices.push(Choice { next, binding, command: None, title: capitalized(hint.does) });
                }
            }
            if self.stack().in_terminal()
                && let Some(key) = bindings.leader()
            {
                choices.push(Choice { next: key, binding: key, command: None, title: format!("Send {key} to shell") });
            }
        }
        choices.sort_by_key(|choice| {
            let name = choice.next.to_string();
            let group = match choice.next.code() {
                keys::KeyCode::Char(c) if c.is_ascii_lowercase() => 0,
                keys::KeyCode::Char(c) if c.is_ascii_uppercase() => 1,
                keys::KeyCode::Char(c) if c.is_ascii_digit() => 2,
                _ => 3,
            };
            (group, name)
        });
        choices
    }

    pub(super) fn follow_leader(&mut self, app: &App, key: &KeyEvent) -> bool {
        if key.kind == KeyEventKind::Repeat || matches!(key.code, KeyCode::Other(_)) {
            return true;
        }
        if key.matches("tab") {
            if let Some(pending) = &mut self.guide.pending {
                pending.page += 1;
            }
            self.guide.draw(app);
            return true;
        }
        let pressed = press(key);
        let choice = self.guide.pending.as_ref().and_then(|pending| {
            let choice = pending.choices.iter().find(|choice| pressed.is(choice.next))?;
            if let Some(command) = choice.command
                && !pending.target.still_applies(command, &self.search_target(app))
            {
                return None;
            }
            Some((choice.binding, choice.command, pending.from_commands))
        });
        self.guide.dismiss(app);
        let Some((binding, command, from_commands)) = choice else { return true };
        if self.following(app, from_commands).iter().any(|now| now.binding == binding && now.command == command) {
            match command {
                None if Some(binding) == self.keys.borrow().leader() => return self.route_key(app, key),
                None => {
                    self.route_key(app, &event(binding));
                }
                Some(_) if self.controls.active() => self.control_key(app, &event(Key::parse("esc").unwrap())),
                Some(command)
                    if let Some(kind) = self.stack().dialog()
                        && self.seen(app).opened_by(kind) == Some(command) =>
                {
                    self.drive(app, kind, |dialogs, around| dialogs.get_mut(kind).key(app, key, true, around));
                }
                Some(Command::Commands) if from_commands => {}
                Some(command) => self.run(app, command),
            }
        }
        true
    }
}
