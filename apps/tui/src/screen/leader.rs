//! After the leader: a thing's letter, then an action's. A pause shows the list the keys so far have opened, and only
//! the showing waits, never a key.

use super::*;
use crate::fit::columns;
use crate::keys::{event, press};
use crate::keys_line::{Line, NamedKeys, stacked};
use lithium_client::keys::guide::{self, Choice, Does, PAUSE, Row};
use lithium_client::keys::map::About;
use lithium_client::keys::{Key, Shown as _};
use lithium_client::listing::NEW_THREAD;
use opentui::style::Stylize;

/// The widest a list is drawn.
const WIDEST: u16 = 96;

/// The least columns a column of a list is given.
const NARROWEST: usize = 30;

/// Between a column of a list and the next.
const BETWEEN: usize = 4;

struct Pending {
    leader: Key,
    /// The keys pressed since the leader.
    after: Vec<Key>,
    from_commands: bool,
    /// The leader pressed again goes to the shell, as the first list says beside Esc.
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
    controls: NamedKeys,
    pending: Option<Pending>,
}

impl Guide {
    pub(super) fn new(app: &App, clicks: &Clicks) -> Self {
        let popup = dialog::Layer::new(app, clicks, WIDEST);
        let heading = Text::new(app, "").wrap(WrapMode::None).margin_edge(Edge::Bottom, 1);
        let rows = Text::new(app, "").wrap(WrapMode::None);
        let named = NamedKeys::new(clicks);
        named.clicked_in(&rows);
        let controls = NamedKeys::new(clicks);
        controls.clicked_in(&heading);
        popup.add(&View::new(app).column().child(&heading).child(&rows));
        app.root().add(&popup.view);
        Self { popup, heading, rows, named, controls, pending: None }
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
        let rows = guide::rows(&pending.choices);
        let most = usize::from(height.saturating_sub(6)).max(1);
        let room = usize::from(width.saturating_sub(8)).min(usize::from(WIDEST) - 4);
        let fits = (room + BETWEEN) / (NARROWEST + BETWEEN);
        let count = guide::columns(rows.len(), most, fits);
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
        let paged = (pages > 1).then_some((pending.page, pages));
        let controls = guide::controls(pending.leader, &pending.after, paged, pending.to_shell);
        let labels: Vec<_> = controls.iter().map(|row| format!("{} {}", row.keys, row.title)).collect();
        let buttons = labels.join("   ");
        let button_width = columns(app, &buttons);
        let pressed = guide::pressed(&pending.after).map(|keys| format!("{keys}   ")).unwrap_or_default();
        let prefix = columns(app, &pressed);
        let reserved = prefix + 3 + button_width;
        let listed: usize = widths.iter().map(|(_, wide)| wide + BETWEEN).sum::<usize>().saturating_sub(BETWEEN);
        let least = reserved + columns(app, &pending.heading);
        let inside = listed.max(least.min(room)).max(NARROWEST.min(room));
        self.popup.set_width(inside as u16 + 4);
        self.popup.fit(app, width, height, dialog::Placement::Center);
        let named = cut_end(app, &pending.heading, inside.saturating_sub(reserved));
        let start = prefix + columns(app, &named);
        let gap = inside.saturating_sub(start + button_width).max(1);
        let parts = labels
            .iter()
            .zip(&controls)
            .map(|(label, row)| (label.as_str(), row.press.map(|key| Click::Key(event(key)))));
        self.controls.show(vec![Line::of(app, start + gap, parts, inside)]);
        self.heading.set_text(vec![
            pressed.fg(theme.foreground).bold(),
            named.fg(theme.foreground),
            format!("{}{buttons}", " ".repeat(gap)).fg(theme.muted),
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

impl Screen {
    pub(super) fn begin_leader(&mut self, app: &App, leader: Key, at_once: bool) {
        // A menu leaves shortcuts to the selection underneath it.
        let from_commands = self.stack().dialog() == Some(DialogKind::Search)
            && self.seen(app).opened_by(DialogKind::Search) == Some(Command::Commands);
        if from_commands || self.stack().dialog() == Some(DialogKind::Help) {
            self.put_away(app);
        }
        // The pane's menu goes, and a resize by key stays as made.
        if self.controls.active() {
            self.controls.dismiss();
            self.give_keys(app);
        }
        if self.stack().place() == CommandPlace::List {
            self.navigation.keep_list();
            self.list.dismiss_actions();
            self.list.unsay();
            self.marks.list(app);
        }
        // A folder picker or a commit review can change its own hints in the same batch of input.
        self.flush(app);
        self.await_key(app, leader, Vec::new(), from_commands, at_once);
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
        let on = |about| match about {
            About::App => None,
            About::Project => self.action_row(app, Command::RenameProject).and_then(|spot| self.list.title_of(spot)),
            About::Pane => Some(self.panes.keys().name()),
            About::Thread if self.stack().dialog() == Some(DialogKind::Settings) => {
                self.dialogs.borrow().settings.archived_thread().and_then(|id| self.list.title_of(Spot::Thread(id)))
            }
            About::Thread if self.stack().place() == CommandPlace::List => self
                .list
                .chosen(app)
                .filter(|spot| !matches!(spot, Spot::Project(_)))
                .and_then(|spot| self.list.title_of(spot)),
            About::Thread => {
                let thread = self.model_of(self.chat_acted_on()).thread_shown();
                let child = match self.stack().keyed_companion() {
                    Some(Companion::Child(id)) => self.daemons.thread(id).map(|thread| thread_title(&thread)),
                    _ => None,
                };
                let titled =
                    || thread.map_or_else(|| NEW_THREAD.to_owned(), |thread| self.list.titled(self.on, &thread));
                Some(child.unwrap_or_else(titled))
            }
        };
        guide::named(after, |about| on(about).map(|on| one_line(app, &on)))
    }

    /// The keys of the list that `after` have opened, each with what it does here.
    fn choices(&self, app: &App, after: &[Key], from_commands: bool) -> Vec<Choice> {
        let own = self.keys_here().own;
        let title = |command| self.command_title(app, command);
        guide::choices(&self.keys.borrow(), after, &self.seen(app), &own, title, from_commands)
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
                    self.remark(app, why);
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
