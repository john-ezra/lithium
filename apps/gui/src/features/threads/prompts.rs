//! The renaming fields and the actions menu stay with the row they act on.

use super::Threads;
use super::actions::Awaiting;
use crate::daemons::Daemons;
use crate::keys::{self, Command, CommandPlace, Hint, KeyContext, KeyResolution};
use crate::listing::Listed;
use crate::look::{self, HAIRLINE, MARGIN, ROW, TEXT, UNIT, one_line};
use crate::parts::{self, Edge, Lit};
use gpui::{
    Anchor, AnchoredPositionMode, AnyElement, App, Bounds, Context, Div, InteractiveElement, IntoElement, Keystroke,
    MouseButton, ParentElement, Pixels, Styled, Window, anchored, deferred, div, point, px, size,
};
use gpui_component::input::Input;
use lithium_client::asking::{self, THREAD_ACTIONS};
use lithium_client::data::OrganizeAction;
use lithium_client::listing::{self, Spot};
use lithium_client::machine::{ProjectAt, ThreadAt};

/// What the list asks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Asking {
    /// A new title for the thread.
    Thread(ThreadAt),
    /// A new name for the project.
    Project(ProjectAt),
    /// The actions of the row, with the one under the menu's cursor.
    Actions(Spot, Command),
}

/// The least a row's menu is wide.
const MENU_LEAST: Pixels = px(200.);

pub(super) const RENAME_KEYS: &[Hint] = &[Hint::own("enter", "rename"), Hint::own("esc", "cancel")];
const CHOOSE_KEYS: &[Hint] = &[Hint::own("enter", "choose"), Hint::own("esc", "cancel"), Hint::own("↑↓", "move")];

impl Threads {
    pub(super) fn open_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.cursor else { return };
        if let Some(first) = self.actions(cx).first() {
            self.asking = Some(Asking::Actions(row, *first));
            window.focus(&self.focus, cx);
        }
    }

    /// As the terminal's: a right click on a thread's row, or a new thread's, chooses it and opens its actions menu,
    /// with the keys, unless the list asks something already or the page's new thread is starting.
    pub(super) fn right_clicked(&mut self, spot: Spot, window: &mut Window, cx: &mut Context<Self>) {
        let starting = Daemons::global(cx).snapshot().new_thread().starting;
        if !spot.has_actions() || self.asking.is_some() || starting {
            return;
        }
        let read = Listed::of(cx);
        self.keyed = true;
        self.acting = false;
        self.cursor = Some(spot);
        self.said = None;
        self.remember(&read, self.order(&read, cx));
        self.open_menu(window, cx);
        cx.notify();
    }

    /// The menu's entries: of the actions, those that work on the row chosen.
    fn actions(&self, cx: &App) -> Vec<Command> {
        THREAD_ACTIONS.iter().copied().filter(|command| self.works(*command, cx)).collect()
    }

    pub(super) fn ask(&mut self, asking: Asking, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.asking = Some(asking);
        let value = value.to_owned();
        self.input.update(cx, |input, cx| {
            input.set_value(value, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    /// The question goes, and the list keeps the keys.
    pub(super) fn hide_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.asking = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// A key while it asks: enter answers, escape cancels, and a choice moves with the arrows. The rest a field types.
    pub(super) fn prompt_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(asking) = self.asking else { return false };
        let key = keystroke.key.as_str();
        if keystroke.modifiers.modified() {
            return false;
        }
        let by = match key {
            "up" => -1,
            "down" => 1,
            _ => 0,
        };
        match (asking, key) {
            (_, "escape") => {
                self.said = None;
                self.hide_question(window, cx);
            }
            (Asking::Actions(_, on), "enter") => self.chose(on, window, cx),
            (Asking::Actions(row, on), _) if by != 0 => {
                let offered = self.actions(cx);
                let at = offered.iter().position(|command| *command == on).unwrap_or(0);
                let at = at.saturating_add_signed(by).min(offered.len().saturating_sub(1));
                self.asking = offered.get(at).map(|on| Asking::Actions(row, *on));
            }
            (Asking::Actions(..), _) => {
                // An action's own key runs it from the menu, as the terminal's does.
                let offered = self.actions(cx);
                let Some(press) = keys::press(keystroke, false) else { return true };
                let entry = |command| offered.contains(&command).then_some(true);
                let pressed = keys::bindings(cx).pressed(&press, CommandPlace::List, entry, &KeyContext::default());
                if let KeyResolution::Runs(command) = pressed {
                    self.chose(command, window, cx);
                }
            }
            (_, "enter") => self.take_answer(asking, window, cx),
            _ => return false,
        }
        cx.notify();
        true
    }

    /// The command chosen from the menu runs as its key would, the menu gone.
    fn chose(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        self.asking = None;
        self.said = None;
        self.act(command, window, cx);
    }

    fn take_answer(&mut self, asking: Asking, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.input.read(cx).value().to_string();
        self.said = None;
        let refused = match asking {
            Asking::Thread(_) => asking::name_refused(false, &value),
            Asking::Project(_) => asking::name_refused(true, &value),
            _ => None,
        };
        if let Some(why) = refused {
            return self.say(why.to_owned(), true);
        }
        let Some(client) = Daemons::global(cx).client() else {
            return self.say("Not sent, as the daemon could not be reached.".to_owned(), true);
        };
        let read = Listed::of(cx);
        match asking {
            Asking::Thread(at) => {
                self.hide_question(window, cx);
                let title = value.trim().to_owned();
                if read.list().threads.get(&at).is_some_and(|listed| listed.title != title) {
                    self.organize_one(at, OrganizeAction::Rename(title), cx);
                }
            }
            Asking::Project(at) => {
                self.awaiting.insert(client.rename_project(at, value.trim().to_owned()), Awaiting::RenameProject);
                self.hide_question(window, cx);
            }
            Asking::Actions(..) => {}
        }
    }

    pub(super) fn asking_hints(&self) -> Option<Vec<Hint>> {
        let keys = match self.asking? {
            Asking::Thread(_) | Asking::Project(_) => RENAME_KEYS,
            Asking::Actions(..) => CHOOSE_KEYS,
        };
        Some(keys.to_vec())
    }

    pub(super) fn typing(&self) -> bool {
        matches!(self.asking, Some(Asking::Thread(_) | Asking::Project(_)))
    }

    pub(super) fn question(&self, cx: &App) -> Option<AnyElement> {
        let asking = self.asking?;
        let read = Listed::of(cx);
        let roster = read.snapshot().roster();
        let (heading, aside) = match asking {
            Asking::Thread(_) => ("Rename thread", None),
            Asking::Project(at) => {
                let name = |machine| one_line(&roster.name(machine));
                let on = listing::project_named(read.list(), read.key_of(), at, name).map(|(_, on)| on);
                ("Rename project", on.map(|on| on.trim().to_owned()).filter(|on| !on.is_empty()))
            }
            Asking::Actions(..) => return None,
        };
        // What is said under the field stands in line with what is typed in it.
        let said = |line: Div| line.px(UNIT * 2.);
        let head = said(div().h(ROW).flex().items_center().gap(UNIT * 2.))
            .child(look::heading(heading).flex_none())
            .children(aside.map(|aside| parts::aside(aside, cx).min_w_0().truncate()));
        let body =
            parts::field(if self.keyed { Edge::Keyed } else { Edge::Rest }, cx).h(ROW).flex().items_center().child(
                Input::new(&self.input).appearance(false).h_full().px(UNIT * 2. - HAIRLINE).py_0().text_size(TEXT),
            );
        let refused = self.said.as_ref().map(|refused| said(self.said_line(refused, cx)));
        Some(
            div()
                .flex_none()
                .mb(UNIT * 2.)
                .flex()
                .flex_col()
                .gap(UNIT * 1.5)
                .child(head)
                .child(body)
                .children(refused)
                .child(parts::rule(cx).mt(UNIT * 1.5))
                .into_any_element(),
        )
    }

    /// The actions menu, held under the row it was opened on, over the rows below, or over the rows above where the
    /// window has no room for it below, as the terminal's menu opens at the foot of its list.
    pub(super) fn menu(&self, spot: Spot, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Asking::Actions(row, on)) = self.asking else { return None };
        if row != spot {
            return None;
        }
        let bindings = keys::bindings(cx);
        let entries = self.actions(cx).into_iter().enumerate().map(|(at, command)| {
            let lit = if command == on { Lit::Marked } else { Lit::No };
            let key = bindings.key_of(command, |command| self.works(command, cx));
            parts::row(lit, cx)
                .id(("action", at))
                .flex_none()
                .justify_between()
                .gap(UNIT * 4.)
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |threads, _, window, cx| {
                        threads.chose(command, window, cx);
                        cx.notify();
                    }),
                )
                .child(div().min_w_0().truncate().child(self.titled(command, cx)))
                .children(key.map(|key| parts::keys_on(&key, lit, cx)))
        });
        // What floats keeps its rows inside its padding, clear of its round corners.
        let menu = parts::float(cx)
            .occlude()
            .min_w(MENU_LEAST)
            .p(UNIT * 1.5)
            .flex()
            .flex_col()
            .font_weight(gpui::FontWeight::NORMAL)
            .children(entries.collect::<Vec<_>>());
        let row = Bounds::new(point(px(0.), px(0.)), size(px(0.), ROW + UNIT));
        let beside = anchored().position_mode(AnchoredPositionMode::Local).attach(row, Anchor::BottomLeft).child(menu);
        let held = div().absolute().top_0().left(MARGIN).child(beside);
        Some(deferred(held).with_priority(1).into_any_element())
    }
}
