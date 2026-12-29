//! After the leader: a thing's letter, then an action's, as in the terminal interface. A pause shows the list the keys
//! so far have opened, over everything, and only the showing waits, never a key. What a list holds, what each of its
//! keys does where the keys are, and how its rows and heading read are the client library's
//! ([`lithium_client::keys::guide`]), so the lists are the terminal's own; this waits out the pause, draws the list
//! floating over the window, and carries out the key chosen.

use super::controls::Controls;
use super::routing::Seen;
use super::{OVER_FROM, Shell};
use crate::daemons::Daemons;
use crate::feature::{Heard, Place, Word};
use crate::keys::{self, Command, CommandPlace, DialogKind, Key, Press, Shown as _, guide};
use crate::look::{MARGIN, ROW, TITLE_WEIGHT, UNIT, one_line};
use crate::parts::{self, Lit};
use crate::shown::{PaneOf, Showing};
use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, Keystroke, MouseButton, ParentElement, Pixels,
    StatefulInteractiveElement, Styled, Task, Window, deferred, div, px,
};
use guide::{Choice, Does, Row};
use lithium_client::agents::thread_title;
use lithium_client::keys::map::About;

/// The least a column of a list is given, and the room between two: the terminal's 30 columns, at about the width of
/// a character, and what sets two columns of rows apart.
const NARROWEST: Pixels = px(240.);
const BETWEEN: Pixels = px(16.);

/// What the list takes of the window's height beside its rows: the room about them, its heading and its foot, and
/// what is left under it.
const BESIDE: Pixels = px(112.);

/// The keys pressed since the leader, until one of them runs something.
pub(super) struct Led {
    leader: Key,
    after: Vec<Key>,
    /// The leader was pressed over the list of commands, which went as it was.
    from_commands: bool,
    /// Whether the list shows: once the pause is over, or at once where the user has already seen a list.
    shows: bool,
    /// Which page of a list too long for the window shows.
    page: usize,
    /// Until the pause is over. Let go with the keys, which ends the wait.
    _pause: Option<Task<()>>,
}

impl Shell {
    /// The leader, and each key after it until one runs something. Says whether it took the key.
    pub(super) fn led_key(
        &mut self,
        keystroke: &Keystroke,
        repeat: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let pending = self.led.is_some();
        let Some(press) = keys::press(keystroke, repeat) else { return pending };
        if pending {
            return self.follow_leader(&press, window, cx);
        }
        let leader = keys::bindings(cx).leader().filter(|leader| press.is(*leader));
        let Some(leader) = leader.filter(|_| self.frame.dragging.is_none() && self.workspace.grip.is_none()) else {
            return false;
        };
        if !repeat {
            self.begin_leader(leader, false, window, cx);
        }
        true
    }

    pub(super) fn begin_leader(&mut self, leader: Key, at_once: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Help and the command palette both show shortcuts for the view they covered.
        let commands = super::DialogKind::Search;
        let seen = Seen { shell: self, window, cx };
        let from_commands = self.dialog == Some(commands) && seen.opened_by(commands) == Some(Command::Commands);
        if from_commands || self.dialog == Some(super::DialogKind::Help) {
            self.put_away_dialog(window, cx);
            self.give_keys(window, cx);
        }
        // The pane's menu goes, and a resize by key stays as made.
        match self.workspace.controls {
            Controls::Off => {}
            Controls::Resize => self.end_resize(true, window, cx),
            Controls::List(_) => {
                self.reset_controls();
                self.give_keys(window, cx);
            }
        }
        self.tell_all(Heard::Word(&Word::Led), window, cx);
        self.await_key(leader, Vec::new(), from_commands, at_once, cx);
    }

    /// Waits for the next key after those pressed, showing their list once the pause is over, or at once where the
    /// user has already seen a list.
    fn await_key(&mut self, leader: Key, after: Vec<Key>, from_commands: bool, at_once: bool, cx: &mut Context<Self>) {
        let pause = (!at_once).then(|| {
            cx.spawn(async move |shell, cx| {
                cx.background_executor().timer(guide::PAUSE).await;
                _ = shell.update(cx, |shell, cx| {
                    if let Some(led) = &mut shell.led {
                        led.shows = true;
                        cx.notify();
                    }
                });
            })
        });
        self.led = Some(Led { leader, after, from_commands, shows: at_once, page: 0, _pause: pause });
        cx.notify();
    }

    /// The keys since the leader are let go, and their list with them.
    pub(super) fn dismiss_leader(&mut self, cx: &mut Context<Self>) {
        if self.led.take().is_some() {
            cx.notify();
        }
    }

    /// A click anywhere before the list shows lets the leader go, as any key that is not the list's does.
    pub(super) fn clicked_while_led(&mut self, cx: &mut Context<Self>) {
        if self.led.as_ref().is_some_and(|led| !led.shows) {
            self.dismiss_leader(cx);
        }
    }

    /// Whether the leader pressed after those keys is the shell's: straight after itself, where a terminal has the
    /// keys.
    fn to_shell(&self, after: &[Key], cx: &App) -> bool {
        after.is_empty() && matches!(self.stack(cx).companion(), Some(PaneOf::Terminal(_)))
    }

    /// The keys of the list that `after` have opened, each with what it does where the keys are now.
    fn choices(&self, after: &[Key], from_commands: bool, window: &Window, cx: &App) -> Vec<Choice> {
        let seen = Seen { shell: self, window, cx };
        let own = self.here(cx).own;
        let title = |command| self.command_title(command, cx);
        guide::choices(&keys::bindings(cx), after, &seen, &own, title, from_commands)
    }

    /// A key after the leader: the list's own, a thing's, or an action's, found as the keys stand now, since a list can
    /// stay up while the app moves on. `false` only for the leader pressed again in a terminal, which is its shell's.
    fn follow_leader(&mut self, press: &Press, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(led) = &mut self.led else { return false };
        if press.repeat {
            return true;
        }
        let (leader, from_commands, shows) = (led.leader, led.from_commands, led.shows);
        if press.matches("tab") {
            led.page += 1;
            cx.notify();
            return true;
        }
        let mut after = led.after.clone();
        if press.matches("escape") {
            match after.pop() {
                Some(_) => self.await_key(leader, after, from_commands, true, cx),
                None => self.dismiss_leader(cx),
            }
            return true;
        }
        if press.is(leader) && self.to_shell(&after, cx) {
            self.dismiss_leader(cx);
            return false;
        }
        let chosen = self.choices(&after, from_commands, window, cx).into_iter().find(|choice| press.is(choice.key));
        self.dismiss_leader(cx);
        let Some(chosen) = chosen else { return true };
        match chosen.does {
            // A thing shown quiet opens all the same: its list says why each of its actions does nothing here.
            Does::Opens => {
                after.push(chosen.key);
                self.await_key(leader, after, from_commands, shows, cx);
            }
            // The view's own key is pressed for it, once this key is done with.
            Does::Own(own) => {
                if let Some(keystroke) = keys::keystroke(own) {
                    let shell = cx.weak_entity();
                    window.defer(cx, move |window, cx| {
                        window.dispatch_keystroke(keystroke, cx);
                        _ = shell.update(cx, |shell, _| shell.down = None);
                    });
                }
            }
            Does::Runs(_, command) if !chosen.works => {
                let seen = Seen { shell: self, window, cx };
                if let Some(why) = self.why_not(command, &seen, cx) {
                    self.remark(why, window, cx);
                }
            }
            Does::Runs(_, command) => {
                let seen = Seen { shell: self, window, cx };
                match self.dialog {
                    // Run again, the command that showed the dialog puts it away.
                    Some(kind) if seen.opened_by(kind) == Some(command) => {
                        self.put_away_dialog(window, cx);
                        self.give_keys(window, cx);
                    }
                    _ if command == Command::Commands && from_commands => {}
                    _ => self.run(command, window, cx),
                }
            }
        }
        true
    }

    /// What the list those keys have opened is called, with what its actions act on.
    fn led_named(&self, after: &[Key], cx: &App) -> String {
        let stack = self.stack(cx);
        let list = self.features.at(Place::Threads);
        let on = |about| match about {
            About::App => None,
            About::Project => list?.acts_on(Command::RenameProject, cx),
            About::Pane => Some(Showing::global(cx).panes().keys().name()),
            About::Thread if stack.place() == CommandPlace::List => list?.acts_on(Command::Rename, cx),
            About::Thread if stack.dialog() == Some(DialogKind::Settings) => {
                self.dialog_view(DialogKind::Settings)?.acts_on(Command::Archive, cx)
            }
            About::Thread => {
                let thread = match stack.keyed_companion() {
                    Some(PaneOf::Child(at)) => Some(at),
                    _ => Showing::global(cx).page().thread(),
                };
                let title = |at| Some(thread_title(&Daemons::global(cx).snapshot().thread(at)?.thread()));
                Some(thread.and_then(title).unwrap_or_else(|| "New thread".to_owned()))
            }
        };
        guide::named(after, |about| on(about).map(|on| one_line(&on)))
    }

    /// The list the keys since the leader have opened, once the pause is over: floating over everything, where a
    /// dialog stands, with the terminal's heading and rows, and its own keys named at its foot. A click on a row
    /// presses its key, and one beside the list lets the leader go.
    pub(super) fn led_list(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let led = self.led.as_ref().filter(|led| led.shows)?;
        let rows = guide::rows(&self.choices(&led.after, led.from_commands, window, cx));
        let viewport = window.viewport_size();
        // As the terminal lays it out: as many rows as the window has room for, in as many columns as fit across.
        let most = (((viewport.height - OVER_FROM - BESIDE) / ROW).floor().max(1.)) as usize;
        let room = (viewport.width - MARGIN * 6.).max(NARROWEST);
        let fits = ((room + BETWEEN) / (NARROWEST + BETWEEN)).floor() as usize;
        let count = guide::columns(rows.len(), most, fits);
        let pages = rows.len().div_ceil(count * most).max(1);
        let page = led.page % pages;
        let shown = rows.chunks(count * most).nth(page).unwrap_or_default();
        let tall = shown.len().div_ceil(count).max(1);
        let cell = (room + BETWEEN) / count as f32 - BETWEEN;

        let pressed = guide::pressed(&led.after).map(|keys| parts::keys(&keys, cx));
        let controls = guide::controls(
            led.leader,
            &led.after,
            (pages > 1).then_some((page, pages)),
            self.to_shell(&led.after, cx),
        );
        let heading = div()
            .h(ROW)
            .px(UNIT * 2.)
            .flex()
            .items_center()
            .gap(UNIT * 2.5)
            .children(pressed)
            .child(div().min_w_0().truncate().font_weight(TITLE_WEIGHT).child(self.led_named(&led.after, cx)));

        let mut at = 0_usize;
        let mut drawn = |row: &Row, key_wide: Pixels| {
            at += 1;
            let line = parts::row(if row.works { Lit::No } else { Lit::Off }, cx)
                .id(("led", at))
                .child(div().flex_none().min_w(key_wide).flex().justify_end().child(parts::keys(&row.keys, cx)))
                .child(div().min_w_0().truncate().child(row.title.clone()));
            match row.press.filter(|_| row.works) {
                Some(key) => line.cursor_pointer().on_click(cx.listener(move |shell, _, window, cx| {
                    shell.follow_leader(&Press::of(key), window, cx);
                })),
                None => line,
            }
        };
        // The keys of a column end level: each has the room of the widest, as drawn.
        let columns: Vec<_> = shown
            .chunks(tall)
            .map(|column| {
                let wide = column.iter().map(|row| parts::keys_wide(&row.keys, window, cx));
                let key_wide = wide.fold(px(0.), Pixels::max);
                let lines: Vec<_> = column.iter().map(|row| drawn(row, key_wide)).collect();
                div().min_w_0().max_w(cell).flex().flex_col().children(lines)
            })
            .collect();

        let keys = controls.into_iter().enumerate().map(|(at, row)| {
            let hint = parts::hint(&row.keys, row.title, cx).id(("leader-control", at));
            match row.press {
                Some(key) => hint.cursor_pointer().on_click(cx.listener(move |shell, _, window, cx| {
                    shell.follow_leader(&Press::of(key), window, cx);
                })),
                None => hint,
            }
        });
        let panel = parts::float(cx)
            .id("leader-list")
            .min_w(NARROWEST + MARGIN * 2.)
            .max_w_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .p(UNIT * 2.)
                    .flex()
                    .flex_col()
                    .gap(UNIT)
                    .child(heading)
                    .child(div().flex().gap(BETWEEN).children(columns)),
            )
            .child(parts::float_foot(cx).flex().gap(MARGIN).children(keys));
        // All under it is dimmed, a dialog too, since the list takes every key until it goes.
        let layer = parts::shade("leader", panel, cx)
            .pt(OVER_FROM)
            .px(MARGIN * 2.)
            .on_mouse_down(MouseButton::Left, cx.listener(|shell, _, _, cx| shell.dismiss_leader(cx)));
        Some(deferred(layer).with_priority(2).into_any_element())
    }
}
