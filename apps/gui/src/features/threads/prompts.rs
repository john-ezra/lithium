//! What the list asks the user in place, as the terminal's does: a new name for a thread or a project; for a project
//! added, its machine and then its folder, typed with the folder browser under it, which lists what the machine's
//! daemon reads, as the app reads no disk; and the actions menu of the row chosen. While it asks, its field types every key but those that run over the list.
//! What it may ask and what it takes are the client library's ([`lithium_client::asking`]).

use super::Threads;
use super::actions::Awaiting;
use super::browse::Browser;
use crate::daemons::Daemons;
use crate::feature::Ask;
use crate::keys::{self, Command, CommandPlace, Hint, KeyContext, KeyResolution};
use crate::listing::Listed;
use crate::look::{self, HAIRLINE, LINE, Look, MARGIN, UNIT, one_line};
use crate::shown::Showing;
use gpui::{
    Anchor, AnchoredPositionMode, AnyElement, App, Bounds, Context, InteractiveElement, IntoElement, Keystroke,
    MouseButton, ParentElement, Styled, Window, anchored, deferred, div, point, prelude::*, px, size,
};
use gpui_component::input::Input;
use lithium_client::asking::{self, ADD_FROM, THREAD_ACTIONS};
use lithium_client::daemons::Page;
use lithium_client::data::OrganizeAction;
use lithium_client::listing::{self, Spot};
use lithium_client::machine::{Machine, ProjectAt, ThreadAt};
use std::collections::HashSet;

/// What the list asks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Asking {
    /// A new title for the thread.
    Thread(ThreadAt),
    /// A new name for the project.
    Project(ProjectAt),
    /// The machine under the cursor, of those a project can be added on.
    Machine(Machine),
    /// The folder of a project added on the machine.
    Folder(Machine, bool),
    /// The actions of the row, with the one under the menu's cursor.
    Actions(Spot, Command),
}

impl Asking {
    /// Whether its field takes what is typed.
    pub(super) fn types(self) -> bool {
        matches!(self, Self::Thread(_) | Self::Project(_) | Self::Folder(..))
    }
}

pub(super) const RENAME_KEYS: &[Hint] = &[Hint::own("enter", "rename"), Hint::own("esc", "cancel")];
const CHOOSE_KEYS: &[Hint] = &[Hint::own("enter", "choose"), Hint::own("esc", "cancel"), Hint::own("↑↓", "move")];

impl Threads {
    pub(super) fn ask_rename(&mut self, read: &Listed, window: &mut Window, cx: &mut Context<Self>) {
        match self.cursor {
            Some(Spot::Thread(at)) => {
                let Some(thread) = read.list().threads.get(&at) else { return };
                let title = thread.title.clone();
                self.ask(Asking::Thread(at), &title, window, cx);
            }
            Some(Spot::Project(key)) => {
                let Some(group) = read.group(key) else { return };
                let (at, project) = group.acts_on(Showing::global(cx).machine());
                let title = project.title.clone();
                self.ask(Asking::Project(at), &title, window, cx);
            }
            _ => {}
        }
    }

    /// As the terminal's: a machine that controls others and has none paired pairs first; with one machine to add on,
    /// its folder is asked at once.
    pub(super) fn ask_to_add(&mut self, read: &Listed, window: &mut Window, cx: &mut Context<Self>) {
        let unpaired = read.snapshot().machines_listed().is_some_and(|group| group.members.is_empty());
        if unpaired && read.snapshot().roster().is_controller(Machine::HERE) {
            return cx.emit(Ask::Run(Command::Pair));
        }
        match self.add_on(read)[..] {
            [only] => self.ask(Asking::Folder(only, false), ADD_FROM, window, cx),
            [] => self.say("No machine is available to add a folder.".to_owned(), true),
            [first, ..] => {
                self.asking = Some(Asking::Machine(first));
                window.focus(&self.focus, cx);
            }
        }
    }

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

    fn add_on(&self, read: &Listed) -> Vec<Machine> {
        let down: HashSet<Machine> = read
            .snapshot()
            .machines()
            .into_iter()
            .filter(|state| state.down.is_some())
            .map(|state| state.machine)
            .collect();
        asking::add_on(&read.snapshot().roster(), |machine| down.contains(&machine))
    }

    pub(super) fn first_folder(&mut self, machine: Machine, window: &mut Window, cx: &mut Context<Self>) {
        self.ask(Asking::Folder(machine, true), &lithium_client::welcome::project_path(machine), window, cx);
    }

    fn ask(&mut self, asking: Asking, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.asking = Some(asking);
        self.browser = match asking {
            Asking::Folder(machine, _) => Some(Browser::new(machine, self.start_from(&Listed::of(cx), machine, cx))),
            _ => None,
        };
        let value = value.to_owned();
        self.input.update(cx, |input, cx| {
            input.set_value(value, window, cx);
            input.focus(window, cx);
        });
        self.browse(cx);
        cx.notify();
    }

    /// The question goes, and the list keeps the keys.
    pub(super) fn hide_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.asking = None;
        self.browser = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// A key while it asks: enter answers, escape cancels, and a choice moves with the arrows. The rest a field types.
    pub(super) fn prompt_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(asking) = self.asking else { return false };
        let key = keystroke.key.as_str();
        if let Asking::Folder(machine, _) = asking
            && key != "escape"
        {
            self.said = None;
            return self.folder_key(keystroke, machine, window, cx);
        }
        if keystroke.modifiers.modified() {
            return false;
        }
        let by = match key {
            "up" => -1,
            "down" => 1,
            _ => 0,
        };
        match (asking, key) {
            (Asking::Folder(_, true), "escape") => self.without_project(window, cx),
            (_, "escape") => {
                self.said = None;
                self.hide_question(window, cx);
            }
            (Asking::Machine(at), "enter") => self.ask(Asking::Folder(at, false), ADD_FROM, window, cx),
            (Asking::Machine(at), _) if by != 0 => {
                let machines = self.add_on(&Listed::of(cx));
                let place = machines.iter().position(|machine| *machine == at).unwrap_or(0);
                let place = place.saturating_add_signed(by).min(machines.len().saturating_sub(1));
                self.asking = machines.get(place).map(|machine| Asking::Machine(*machine));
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
            (Asking::Machine(_), _) => {}
            (_, "enter") => self.take_answer(asking, window, cx),
            _ => return false,
        }
        cx.notify();
        true
    }

    fn without_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Asking::Folder(on, true)) = self.asking else { return };
        self.said = None;
        self.hide_question(window, cx);
        self.first_permissions(on, String::new(), cx);
    }

    pub(super) fn first_permissions(&self, on: Machine, folder: String, cx: &mut Context<Self>) {
        crate::preferences::await_permissions(on, folder, cx);
        cx.emit(Ask::Close);
        cx.emit(Ask::PutUp(crate::feature::Opening::ResumeSetup));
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
            Asking::Folder(machine, _) => self.add_folder(machine, &value, window, cx),
            Asking::Machine(_) | Asking::Actions(..) => {}
        }
    }

    /// The folder the path names is added as a project on the machine, as the daemon makes it.
    pub(super) fn add_folder(&mut self, machine: Machine, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = Daemons::global(cx).client() else {
            return self.say("Not sent, as the daemon could not be reached.".to_owned(), true);
        };
        match asking::folder_from(path, self.start_from(&Listed::of(cx), machine, cx).as_deref()) {
            Ok(folder) => {
                let ticket = client.add_project(machine, folder.clone());
                let first = matches!(self.asking, Some(Asking::Folder(_, true)));
                self.awaiting.insert(ticket, Awaiting::AddProject(machine, folder, first));
                self.hide_question(window, cx);
            }
            Err(why) => self.say(why.to_owned(), true),
        }
    }

    /// The folder of the project the page has open on the machine, which a relative path starts from.
    fn start_from(&self, read: &Listed, machine: Machine, cx: &App) -> Option<String> {
        let project = match Showing::global(cx).page() {
            Page::Thread(at) if at.machine == machine => {
                let thread = read.list().threads.get(&at)?;
                read.list().projects.get(&ProjectAt::new(machine, thread.project))
            }
            Page::New(on) if on == machine => {
                read.list().project_in(machine, &read.snapshot().new_thread().choices.folder)
            }
            _ => None,
        };
        project.map(|project| project.folder.clone())
    }

    /// Where the daemon does not add it, it is asked for again as typed while the list has the keys.
    pub(super) fn not_added(
        &mut self,
        machine: Machine,
        folder: &str,
        first: bool,
        reason: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reason = reason.to_owned();
        if self.keyed {
            self.ask(Asking::Folder(machine, first), folder, window, cx);
        }
        self.say(format!("Cannot add it: {reason}"), true);
    }

    pub(super) fn asking_hints(&self, cx: &App) -> Option<Vec<Hint>> {
        let keys = match self.asking? {
            Asking::Thread(_) | Asking::Project(_) => RENAME_KEYS,
            Asking::Machine(_) | Asking::Actions(..) => CHOOSE_KEYS,
            Asking::Folder(_, first) => {
                let mut keys = self.folder_hints(cx)?;
                if first {
                    keys.retain(|hint| hint.key != "esc");
                    keys.push(Hint::own("esc", "start without a project"));
                }
                return Some(keys);
            }
        };
        Some(keys.to_vec())
    }

    /// Whether a question shows under the bar, which says what it refuses.
    pub(super) fn questioning(&self) -> bool {
        self.asking.is_some_and(|asking| !matches!(asking, Asking::Actions(..)))
    }

    pub(super) fn typing(&self) -> bool {
        self.asking.is_some_and(Asking::types)
    }

    /// The question, under the bar: what it asks and where, the field or the machines to choose among, and what was
    /// refused.
    pub(super) fn question(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let asking = self.asking.filter(|asking| !matches!(asking, Asking::Actions(..)))?;
        let colors = Look::global(cx).colors;
        let read = Listed::of(cx);
        let roster = read.snapshot().roster();
        let (heading, aside) = match asking {
            Asking::Thread(_) => ("Rename thread", None),
            Asking::Project(at) => {
                let name = |machine| one_line(&roster.name(machine));
                let on = listing::project_named(read.list(), read.key_of(), at, name).map(|(_, on)| on);
                ("Rename project", on.map(|on| on.trim().to_owned()).filter(|on| !on.is_empty()))
            }
            Asking::Machine(_) => ("Add project", None),
            Asking::Folder(machine, _) => {
                ("Add project", roster.paired_name(machine).map(|name| format!("on {}", one_line(&name))))
            }
            Asking::Actions(..) => return None,
        };
        let head = div()
            .flex()
            .gap(UNIT * 2.)
            .child(look::heading(heading))
            .children(aside.map(|aside| div().text_color(colors.muted).child(aside)));
        let body = match asking {
            Asking::Machine(on) => {
                let machines = self.add_on(&read);
                let rows = machines
                    .into_iter()
                    .enumerate()
                    .map(|(at, machine)| {
                        let name = roster
                            .paired_name(machine)
                            .map_or_else(|| "This machine".to_owned(), |name| one_line(&name));
                        div()
                            .id(("machine", at))
                            .px(UNIT * 2.)
                            .line_height(LINE)
                            .cursor_pointer()
                            .when(machine == on, |row| row.bg(colors.highlight))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |threads, _, window, cx| {
                                    threads.ask(Asking::Folder(machine, false), ADD_FROM, window, cx)
                                }),
                            )
                            .child(name)
                    })
                    .collect::<Vec<_>>();
                div().flex().flex_col().children(rows).into_any_element()
            }
            _ => div()
                .bg(colors.raised)
                .border_l(px(3.))
                .border_color(colors.accent)
                .px(UNIT * 2.)
                .py(UNIT)
                .child(Input::new(&self.input).appearance(false))
                .into_any_element(),
        };
        let said = self.said.as_ref().map(|said| {
            div().text_color(if said.refusing { colors.error } else { colors.muted }).child(said.text.clone())
        });
        let inherited = match asking {
            Asking::Folder(machine, false) => read.snapshot().offer(machine).map(|offer| {
                let mode = lithium_client::chooser::mode_name(offer.default_mode);
                div().text_color(colors.muted).child(format!("{mode} · /permissions in chat"))
            }),
            _ => None,
        };
        let folders = match asking {
            Asking::Folder(machine, _) => self.folders(machine, cx),
            _ => None,
        };
        Some(
            div()
                .px(MARGIN)
                .flex()
                .flex_col()
                .gap(UNIT * 2.)
                .child(head)
                .child(body)
                .when(matches!(asking, Asking::Folder(_, true)), |list| {
                    list.child(
                        div()
                            .id("without-project")
                            .cursor_pointer()
                            .text_color(colors.muted)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|threads, _, window, cx| threads.without_project(window, cx)),
                            )
                            .child("Start without a project"),
                    )
                })
                .children(inherited)
                .children(said)
                .children(folders)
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
        let colors = Look::global(cx).colors;
        let bindings = keys::bindings(cx);
        let entries = self.actions(cx).into_iter().enumerate().map(|(at, command)| {
            let title = self.titled(command, cx);
            let key = bindings.key_of(command, |command| self.works(command, cx)).unwrap_or_default();
            div()
                .id(("action", at))
                .flex()
                .justify_between()
                .gap(UNIT * 4.)
                .px(UNIT * 2.)
                .line_height(LINE)
                .cursor_pointer()
                .when(command == on, |entry| entry.bg(colors.highlight))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |threads, _, window, cx| {
                        threads.chose(command, window, cx);
                        cx.notify();
                    }),
                )
                .child(title)
                .child(div().text_color(colors.muted).child(key))
        });
        let menu = div()
            .occlude()
            .min_w(px(200.))
            .py(UNIT)
            .bg(colors.raised)
            .border(HAIRLINE)
            .border_color(colors.border)
            .children(entries.collect::<Vec<_>>());
        let row = Bounds::new(point(px(0.), px(0.)), size(px(0.), LINE + UNIT));
        let beside = anchored().position_mode(AnchoredPositionMode::Local).attach(row, Anchor::BottomLeft).child(menu);
        let held = div().absolute().top_0().left(MARGIN).child(beside);
        Some(deferred(held).with_priority(1).into_any_element())
    }
}
