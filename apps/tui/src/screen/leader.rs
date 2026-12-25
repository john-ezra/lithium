//! After the leader: a thing's letter, then an action's. A pause shows the list the keys so far have opened, and only
//! the showing waits, never a key.

use super::*;
use crate::fit::columns;
use crate::keys::{event, press};
use crate::keys_line::{Line, NamedKeys, stacked};
use lithium_client::keys::map::About;
use lithium_client::keys::{Key, Shortcut, Shown as _};
use lithium_client::search::capitalized;
use opentui::style::Stylize;

const PAUSE: Duration = Duration::from_millis(200);

/// The widest a list is drawn.
const WIDEST: u16 = 96;

/// A list longer than this takes a second column where there is room for one.
const TALLEST: usize = 12;

/// The least columns a column of a list is given.
const NARROWEST: usize = 30;

/// Between a column of a list and the next.
const BETWEEN: usize = 4;

/// What a key of the list the keys have opened does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Does {
    Opens,
    Runs(Shortcut, Command),
    /// An action of the view's own, which its own key runs.
    Own(Key),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Choice {
    key: Key,
    title: String,
    does: Does,
    /// Drawn quiet where it does nothing here.
    works: bool,
}

struct Pending {
    leader: Key,
    /// The keys pressed since the leader.
    after: Vec<Key>,
    from_commands: bool,
    /// The leader pressed again goes to the shell, as it does from a terminal's first list. No row of the list, which
    /// holds the things alone: the list says so beside Esc.
    to_shell: bool,
    target: palette::SearchTarget,
    heading: String,
    choices: Vec<Choice>,
    /// Until the pause is over, when the list shows.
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
        let popup = dialog::Layer::new(app, clicks, WIDEST);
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

    /// Whether a list shows, which then has the keys and the clicks.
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
        let rows = rows(&pending.choices);
        let most = usize::from(height.saturating_sub(6)).max(1);
        let room = usize::from(width.saturating_sub(8)).min(usize::from(WIDEST) - 4);
        let fits = (room + BETWEEN) / (NARROWEST + BETWEEN);
        let count = rows.len().div_ceil(most.min(TALLEST)).clamp(1, fits.clamp(1, 3));
        let pages = rows.len().div_ceil(count * most).max(1);
        pending.page %= pages;
        let page = rows.chunks(count * most).nth(pending.page).unwrap_or_default();
        let tall = page.len().div_ceil(count).max(1);
        let cell = (room + BETWEEN) / count - BETWEEN;
        let wide = |column: &[Row]| {
            let key = column.iter().map(|row| columns(app, &row.keys)).max().unwrap_or_default();
            let title = column.iter().map(|row| columns(app, &row.title)).max().unwrap_or_default();
            (key.min(cell), (key + 2 + title).min(cell))
        };
        let widths: Vec<(usize, usize)> = page.chunks(tall).map(wide).collect();
        let theme = app.theme();
        let more = if pages > 1 { format!("tab {}/{}   ", pending.page + 1, pages) } else { String::new() };
        let back = if pending.after.is_empty() { "cancel" } else { "back" };
        let shell = if pending.to_shell { format!("{} to shell   ", pending.leader) } else { String::new() };
        let controls = format!("{more}{shell}esc {back}");
        let pressed = pending.after.iter().fold(pending.leader.to_string(), |keys, key| format!("{keys} {key}"));
        let listed: usize = widths.iter().map(|(_, wide)| wide + BETWEEN).sum::<usize>().saturating_sub(BETWEEN);
        let least = columns(app, &pressed) + 3 + columns(app, &pending.heading) + 3 + controls.len();
        let inside = listed.max(least.min(room)).max(NARROWEST.min(room));
        self.popup.set_width(inside as u16 + 4);
        self.popup.fit(app, width, height, dialog::Placement::Center);
        let named = cut_end(app, &pending.heading, inside.saturating_sub(columns(app, &pressed) + 6 + controls.len()));
        let gap = inside.saturating_sub(columns(app, &pressed) + 3 + columns(app, &named) + controls.len()).max(1);
        self.heading.set_text(vec![
            pressed.fg(theme.foreground).bold(),
            format!("   {named}").fg(theme.foreground),
            format!("{}{controls}", " ".repeat(gap)).fg(theme.muted),
        ]);

        let mut lines = Vec::new();
        let mut clicks = Vec::new();
        for line in 0..tall {
            let mut spans = Vec::new();
            let mut keys = Vec::new();
            let mut from = 0;
            for (column, row) in page.iter().skip(line).step_by(tall).enumerate() {
                let (key_wide, wide) = widths[column];
                let key = cut_end(app, &row.keys, key_wide);
                let title = cut_end(app, &row.title, wide.saturating_sub(key_wide + 2));
                let gap = (wide + BETWEEN).saturating_sub(key_wide + 2 + columns(app, &title));
                let (key_color, title_color) =
                    if row.works { (theme.accent, theme.foreground) } else { (theme.muted, theme.muted) };
                let pad = key_wide.saturating_sub(columns(app, &key));
                spans.push(format!("{}{key}", " ".repeat(pad)).fg(key_color).bold());
                spans.push(format!("  {title}{}", " ".repeat(gap)).fg(title_color));
                if let Some(press) = row.press.filter(|_| row.works) {
                    keys.push((from..from + wide, Click::Key(event(press))));
                }
                from += wide + BETWEEN;
            }
            lines.push(spans);
            clicks.push(Line::clickable(keys));
        }
        self.rows.set_text(stacked(lines));
        self.named.show(clicks);
        self.popup.show(true);
    }
}

/// A row of a list as drawn: a key and what it does, or the keys that do the same in each direction or by each number.
struct Row {
    keys: String,
    title: String,
    works: bool,
    /// The key a click on the row presses, where the row has one key.
    press: Option<Key>,
}

fn rows(choices: &[Choice]) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut last = None;
    for choice in choices {
        let together = match choice.does {
            Does::Runs(_, command) => command.together(),
            _ => None,
        };
        match rows.last_mut() {
            Some(row) if together.is_some() && together == last => {
                row.keys = match (row.keys.split_once('-'), choice.key.code()) {
                    (Some((first, _)), keys::KeyCode::Char(digit)) => format!("{first}-{digit}"),
                    (None, keys::KeyCode::Char(digit)) => format!("{}-{digit}", row.keys),
                    _ => format!("{} {}", row.keys, shown(choice.key)),
                };
                row.works |= choice.works;
                row.press = None;
            }
            _ => rows.push(Row {
                keys: shown(choice.key),
                title: together.map_or_else(|| choice.title.clone(), str::to_owned),
                works: choice.works,
                press: Some(choice.key),
            }),
        }
        last = together;
    }
    rows
}

/// An arrow as it is drawn on its key.
fn shown(key: Key) -> String {
    match (key.code(), key.modifiers() == keys::Modifiers::NONE) {
        (keys::KeyCode::Left, true) => "←".to_owned(),
        (keys::KeyCode::Down, true) => "↓".to_owned(),
        (keys::KeyCode::Up, true) => "↑".to_owned(),
        (keys::KeyCode::Right, true) => "→".to_owned(),
        _ => key.to_string(),
    }
}

impl Screen {
    pub(super) fn begin_leader(&mut self, app: &App, leader: Key) {
        // A menu leaves shortcuts to the selection underneath it.
        let from_commands = self.stack().dialog() == Some(DialogKind::Search)
            && self.seen(app).opened_by(DialogKind::Search) == Some(Command::Commands);
        if from_commands {
            self.put_away(app);
        }
        // The pane's menu goes, and a resize by key stays as made.
        if self.controls.active() {
            self.controls.dismiss();
            self.give_keys(app);
        }
        if self.stack().place() == CommandPlace::List {
            self.navigation.keep_list();
            if self.list.dismiss_actions() {
                self.marks.list(app);
            }
        }
        // A folder picker or a commit review can change its own hints in the same batch of input.
        self.flush(app);
        self.await_key(app, leader, Vec::new(), from_commands, false);
    }

    /// Waits for the next key after those pressed, showing their list once the pause is over, or at once where the
    /// user has already seen a list.
    fn await_key(&mut self, app: &App, leader: Key, after: Vec<Key>, from_commands: bool, at_once: bool) {
        self.guide.dismiss(app);
        let this = self.this.clone();
        let timer = (!at_once).then(|| {
            app.set_timeout(PAUSE, move |cx| {
                if let Some(screen) = this.upgrade() {
                    let mut screen = screen.borrow_mut();
                    if let Some(pending) = &mut screen.guide.pending {
                        pending.timer = None;
                        screen.show_guide(cx.app());
                    }
                }
            })
        });
        self.guide.pending = Some(Pending {
            leader,
            heading: self.heading(app, &after),
            choices: self.choices(app, &after, from_commands),
            to_shell: self.to_shell(&after),
            after,
            from_commands,
            target: self.search_target(app),
            timer,
            focus: None,
            page: 0,
        });
        if at_once {
            self.show_guide(app);
        }
    }

    /// The list has the keys while it shows, and what had them has them back as it goes.
    fn show_guide(&mut self, app: &App) {
        if let Some(pending) = &mut self.guide.pending {
            pending.focus = app.focused();
            app.blur();
            self.guide.draw(app);
        }
    }

    pub(super) fn refresh_guide(&mut self, app: &App) {
        let current = self.search_target(app);
        let Some(pending) = &self.guide.pending else { return };
        let mut choices = self.choices(app, &pending.after, pending.from_commands);
        let heading = self.heading(app, &pending.after);
        let to_shell = self.to_shell(&pending.after);
        let Some(pending) = &mut self.guide.pending else { return };
        for choice in &mut choices {
            if let Does::Runs(_, command) = choice.does {
                choice.works &= pending.target.still_applies(command, &current);
            }
        }
        if choices != pending.choices || heading != pending.heading || to_shell != pending.to_shell {
            pending.choices = choices;
            pending.heading = heading;
            pending.to_shell = to_shell;
            self.guide.draw(app);
        }
    }

    /// Whether the leader pressed after those keys is the shell's: straight after itself, where a terminal has the
    /// keys.
    fn to_shell(&self, after: &[Key]) -> bool {
        after.is_empty() && self.stack().in_terminal()
    }

    /// What the list those keys have opened is called, with what its actions act on.
    fn heading(&self, app: &App, after: &[Key]) -> String {
        let Some(list) = keys::map::list(after) else { return "Shortcuts".to_owned() };
        let on = match list.about {
            About::App => None,
            About::Project => self.action_row(app, Command::RenameProject).and_then(|spot| self.list.title_of(spot)),
            About::Pane => Some(self.panes.keys().name()),
            About::Thread if self.stack().place() == CommandPlace::List => self
                .list
                .chosen(app)
                .filter(|spot| !matches!(spot, Spot::Project(_)))
                .and_then(|spot| self.list.title_of(spot)),
            About::Thread => {
                let thread = self.model_of(self.chat_acted_on()).thread_shown();
                let child = match self.stack().keyed_companion() {
                    Some(Companion::Child(id)) => self.daemons.thread(id).map(|thread| thread.title().into_owned()),
                    _ => None,
                };
                let titled =
                    || thread.map_or_else(|| "New thread".to_owned(), |thread| self.list.titled(self.on, &thread));
                Some(child.unwrap_or_else(titled))
            }
        };
        match on {
            Some(on) => format!("{} · {}", list.title, one_line(app, &on)),
            None => list.title.to_owned(),
        }
    }

    /// The keys of the list that `after` have opened, each with what it does here: the list's in its own order, then
    /// what the view with the keys adds of its own.
    fn choices(&self, app: &App, after: &[Key], from_commands: bool) -> Vec<Choice> {
        let bindings = self.keys.borrow();
        let seen = self.seen(app);
        let closes = self.stack().dialog().and_then(|dialog| seen.opened_by(dialog));
        let own = self.keys_here().own;
        let own = || own.iter().filter_map(|hint| Some((hint.local_sequence?, hint.does)));
        let mut choices = Vec::new();
        for listed in bindings.listed(after) {
            let here: Vec<Key> = after.iter().copied().chain([listed.key]).collect();
            if let Some(list) = listed.opens {
                let inside =
                    self.live(app, &bindings, &here) || own().any(|((_, steps), _)| steps.keys().starts_with(&here));
                // Every row of the first list opens one. Under a thing, a row that does is told from its actions.
                let title = if after.is_empty() { list.title.to_owned() } else { format!("{}…", list.title) };
                choices.push(Choice { key: listed.key, title, does: Does::Opens, works: inside });
                continue;
            }
            let Some(&(shortcut, first)) = listed.runs.last() else { continue };
            let runs =
                bindings.typed(shortcut, self.stack().place(), |command| keys::led(command, &seen), &self.context());
            let (command, works) = match runs {
                KeyResolution::Runs(command) => (command, true),
                KeyResolution::Idle | KeyResolution::Unbound => (first, false),
            };
            let title = match command {
                _ if works && closes == Some(command) => "Close",
                Command::Commands if from_commands => "Close commands",
                _ => self.command_title(app, command),
            };
            choices.push(Choice {
                key: listed.key,
                title: title.to_owned(),
                does: Does::Runs(shortcut, command),
                works,
            });
        }
        for ((direct, steps), does) in own() {
            let Some((key, lists)) = steps.keys().split_last() else { continue };
            if lists != after {
                continue;
            }
            let choice = Choice { key: *key, title: capitalized(does), does: Does::Own(direct), works: true };
            match choices.iter_mut().find(|choice| choice.key == *key) {
                Some(taken) if taken.works => {}
                Some(idle) => *idle = choice,
                None => choices.push(choice),
            }
        }
        choices
    }

    /// Whether any action in the list those keys open, or in a list under it, works here.
    fn live(&self, app: &App, bindings: &Keys, keys: &[Key]) -> bool {
        let seen = self.seen(app);
        bindings.listed(keys).iter().any(|listed| match listed.runs.last() {
            Some(&(shortcut, _)) if listed.opens.is_none() => matches!(
                bindings.typed(shortcut, self.stack().place(), |command| keys::led(command, &seen), &self.context()),
                KeyResolution::Runs(_)
            ),
            _ => {
                let inside: Vec<Key> = keys.iter().copied().chain([listed.key]).collect();
                self.live(app, bindings, &inside)
            }
        })
    }

    pub(super) fn follow_leader(&mut self, app: &App, key: &KeyEvent) -> bool {
        if key.kind == KeyEventKind::Repeat || matches!(key.code, KeyCode::Other(_)) {
            return true;
        }
        let Some(pending) = &mut self.guide.pending else { return false };
        let (leader, from_commands, shows) = (pending.leader, pending.from_commands, pending.timer.is_none());
        if key.matches("tab") {
            pending.page += 1;
            self.guide.draw(app);
            return true;
        }
        let mut after = pending.after.clone();
        if key.matches("escape") {
            match after.pop() {
                Some(_) => self.await_key(app, leader, after, from_commands, true),
                None => self.guide.dismiss(app),
            }
            return true;
        }
        let pressed = press(key);
        if pressed.is(leader) && self.to_shell(&after) {
            self.guide.dismiss(app);
            return self.route_key(app, key);
        }
        let current = self.search_target(app);
        let Some(pending) = &self.guide.pending else { return false };
        let chosen = pending.choices.iter().find(|choice| pressed.is(choice.key)).cloned();
        let stale = |command| !pending.target.still_applies(command, &current);
        let changed = matches!(chosen, Some(Choice { does: Does::Runs(_, command), .. }) if stale(command));
        // What the list offered is found again as the keys stand now, since a list can stay up while the app moves on.
        let chosen = chosen.filter(|_| !changed).and_then(|chosen| {
            let now = self.choices(app, &after, from_commands);
            now.into_iter().find(|now| now.key == chosen.key && now.does == chosen.does)
        });
        self.guide.dismiss(app);
        let Some(chosen) = chosen else { return true };
        match chosen.does {
            // A thing shown quiet opens all the same: its list says why each of its actions does nothing here.
            Does::Opens => {
                after.push(chosen.key);
                self.await_key(app, leader, after, from_commands, shows);
            }
            Does::Own(direct) => {
                self.route_key(app, &event(direct));
            }
            Does::Runs(_, command) if !chosen.works => {
                if let Some(why) = self.action_reason(app, command) {
                    self.note(why.to_owned());
                    self.marks.page(app);
                }
            }
            Does::Runs(_, command) => match self.stack().dialog() {
                Some(kind) if self.seen(app).opened_by(kind) == Some(command) => {
                    self.drive(app, kind, |dialogs, around| dialogs.get_mut(kind).key(app, key, true, around));
                }
                _ if command == Command::Commands && from_commands => {}
                _ => self.run(app, command),
            },
        }
        true
    }
}
