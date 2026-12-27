//! The pane menu, which a right click on a pane's bar opens over the pane, and what its rows do: as the terminal
//! interface's, whose rows, lists and keys are the client library's ([`menu`]). The leader's commands that arrange
//! the panes go through its rows' actions too. While it is up it takes every key but the leader and one bound to
//! quit, as the terminal's does, so nothing under it is typed into.

use super::Shell;
use super::confirming::Asker;
use crate::daemons::Daemons;
use crate::feature::{Confirmation, Place};
use crate::keys::{self, Command, CommandPlace, KeyResolution, PaneDirection, entry_of};
use crate::look::{self, LINE, Look, UNIT};
use crate::panes;
use crate::shown::{PaneOf, Showing};
use gpui::{
    AnyElement, App, Context, ElementId, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use lithium_client::commands::terminal::TerminalAt;
use lithium_client::panes::layout::PaneLayout;
use lithium_client::panes::menu::{self, Action, Facts, Menu, Pressed, Resizing, Row, Then};
use lithium_client::panes::{Adjustment, Companion, NoRoom, Pane};

/// What is up over the panes.
#[derive(Default)]
pub(super) enum Controls {
    #[default]
    Off,
    /// One of the menu's lists.
    List(Menu),
    /// Resizing by key, begun from the menu.
    Resize,
}

/// As wide as the terminal's menu at its narrowest, 32 columns, and at its widest, 70.
const NARROWEST: f32 = 280.;
const WIDEST: f32 = 560.;

impl Shell {
    /// The menu for the pane with the keys.
    pub(super) fn pane_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let menu = self.menu_facts(window, cx, menu::pane_menu);
        self.workspace.controls = Controls::List(menu);
        cx.notify();
    }

    /// What the pane with the keys can show instead, as its menu's "Change contents" lists it.
    pub(super) fn choose_contents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Pane::Companion(old) = Showing::global(cx).panes().keys() {
            self.pane_action(Action::Destination(old), window, cx);
        }
    }

    /// Nothing is up over the panes, as when what they show changes or the page turns.
    pub(super) fn reset_controls(&mut self) {
        self.workspace.controls = Controls::Off;
    }

    /// What the menu is made from as the window stands, given to `made`.
    fn menu_facts<R>(&self, window: &Window, cx: &App, made: impl FnOnce(&Facts) -> R) -> R {
        let bindings = keys::bindings(cx);
        let command = |command| {
            let entry = entry_of(command);
            let label = self.answering(command, cx).map_or(entry.title, |owner| owner.title(command, cx));
            Row { label: label.to_owned(), key: bindings.key_of(command, |_| true), action: Action::Run(command) }
        };
        let showing = Showing::global(cx);
        let snapshot = Daemons::global(cx).snapshot();
        let running =
            showing.page().thread().and_then(|at| snapshot.thread(at)).map(|of| of.thread().terminals.clone());
        // The window's terminal panes are not drawn yet, so a terminal the daemon runs is taken to be running.
        let runs = |number| running.as_ref().is_some_and(|running| running.contains(&number));
        made(&Facts {
            panes: showing.panes(),
            views: Showing::global(cx).views(cx),
            resize: self.works(Command::ResizePane(PaneDirection::Right), window, cx),
            command: &command,
            line: &look::one_line,
            offers: &|| {
                let named = self.features.at(Place::Page).map(|page| page.files_named(cx)).unwrap_or_default();
                panes::offered_in_place(named, cx)
            },
            runs: &runs,
        })
    }

    /// The row's action carried out, or the list it leads to put up.
    pub(super) fn pane_action(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_controls();
        self.give_keys(window, cx);
        match self.menu_facts(window, cx, |facts| menu::then(action, facts)) {
            Then::List(menu) => self.workspace.controls = Controls::List(menu),
            Then::Do(Action::Run(command)) => {
                if self.works(command, window, cx) {
                    self.run(command, window, cx);
                }
            }
            Then::Do(Action::End(old, new)) => {
                let question = format!("End {} and discard its history?", Pane::Companion(old).name());
                let confirmation = Confirmation::new(question, "", ["Cancel", "End terminal"]);
                self.confirm(Asker::EndTerminal(old, new), confirmation, window, cx);
            }
            Then::Do(Action::Replace(old, new) | Action::Keep(old, new)) => {
                self.replace_view(old, new, false, window, cx)
            }
            Then::Do(Action::Hide(old)) => self.close_pane(old, window, cx),
            Then::Do(Action::Arrange(change)) => self.arrange_panes(change, window, cx),
            Then::Do(Action::Undo) => self.undo_arrangement(window, cx),
            Then::Do(Action::Resize) => {
                cx.global_mut::<Showing>().arrange(|panes| panes.begin_resize());
                self.workspace.controls = Controls::Resize;
            }
            Then::Do(Action::Move | Action::Swap | Action::Choose | Action::Destination(_)) => {}
        }
        cx.notify();
    }

    /// The pane with the keys shows `new` in place of `old`; `end` ends `old`, a terminal, on its daemon first.
    pub(super) fn replace_view(
        &mut self,
        old: PaneOf,
        new: PaneOf,
        end: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panes = Showing::global(cx).panes();
        if !Showing::global(cx).views(cx) || !panes.shows(old) || panes.shows(new) {
            return;
        }
        if end && let Companion::Terminal(number) = old {
            let at = Showing::global(cx).page().thread();
            let client = Daemons::global(cx).client();
            let Some((at, client)) = at.zip(client) else {
                return self.remark("Could not close this terminal.", window, cx);
            };
            client.close_terminal(TerminalAt::new(at, number));
        }
        self.reset_controls();
        self.arrange(|panes, _| panes.replace(old, new), window, cx);
    }

    /// Moved, swapped, rotated or equalized, where the panes then keep their least side by side, the columns giving
    /// way as they would to them.
    pub(super) fn arrange_panes(&mut self, change: Adjustment, window: &mut Window, cx: &mut Context<Self>) {
        let proposed = Showing::global(cx).panes().propose(change, self.space(window, cx));
        let room = self.space_for(proposed.panes(), window);
        match self.arrange(|panes, _| panes.adopt(proposed, room), window, cx) {
            Ok(()) => {}
            Err(NoRoom) => self.remark(NoRoom::SAID, window, cx),
        }
    }

    /// The arrangement before the last change to it, while the same panes are open.
    pub(super) fn undo_arrangement(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.arrange(|panes, _| panes.undo(), window, cx);
    }

    /// While something is up over the panes, it hears every key but quitting. Says whether it took the key.
    pub(super) fn controls_key(
        &mut self,
        keystroke: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if matches!(self.workspace.controls, Controls::Off) {
            return false;
        }
        let Some(press) = keys::press(keystroke, false) else { return true };
        let bindings = keys::bindings(cx);
        let context = self.key_context(cx);
        let runs = |command| {
            bindings.pressed(&press, CommandPlace::Page, |other| (other == command).then_some(true), &context)
                == KeyResolution::Runs(command)
        };
        if runs(Command::Quit) {
            return false;
        }
        match &mut self.workspace.controls {
            Controls::Off => return false,
            Controls::Resize => match menu::resizing(&press) {
                Some(Resizing::Done) => self.end_resize(true, window, cx),
                Some(Resizing::Cancel) => self.end_resize(false, window, cx),
                Some(Resizing::Step(toward, steps)) => {
                    let space = self.space(window, cx);
                    cx.global_mut::<Showing>().arrange(|panes| panes.resize_step(toward, steps, space));
                }
                None => {}
            },
            Controls::List(menu) => match menu.pressed(&press) {
                Pressed::Back => {
                    self.reset_controls();
                    self.give_keys(window, cx);
                }
                Pressed::Chose(action) => self.pane_action(action, window, cx),
                Pressed::Took => {}
            },
        }
        cx.notify();
        true
    }

    /// Resizing by key ends, the panes kept as resized, or put back as they were before it began.
    pub(super) fn end_resize(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_controls();
        match keep {
            true => self.arranged(window, cx),
            false => self.undo_arrangement(window, cx),
        }
    }

    /// What is up over the panes, at the top left of the pane with the keys.
    pub(super) fn controls(&self, laid: &PaneLayout, cx: &mut Context<Self>) -> Option<AnyElement> {
        let colors = Look::global(cx).colors;
        let area = laid.area(Showing::global(cx).panes().keys())?;
        let row = |id: ElementId, fill, color| {
            div()
                .id(id)
                .h(LINE + UNIT * 2.)
                .px(UNIT * 3.)
                .flex()
                .items_center()
                .gap(UNIT * 4.)
                .bg(fill)
                .text_color(color)
        };
        let lines: Vec<AnyElement> = match &self.workspace.controls {
            Controls::Off => return None,
            Controls::Resize => {
                vec![row("resizing".into(), colors.surface, colors.foreground).child(menu::RESIZING).into_any_element()]
            }
            Controls::List(menu) => {
                let found = menu.found();
                let marked = menu.marked();
                let mut lines =
                    vec![row("heading".into(), colors.surface, colors.muted).child(menu.heading()).into_any_element()];
                if found.is_empty() {
                    lines.push(
                        row("none".into(), colors.surface, colors.foreground)
                            .child(menu::NO_MATCHES)
                            .into_any_element(),
                    );
                }
                for (at, shown) in found.into_iter().enumerate() {
                    let (fill, words) = match marked == Some(at) {
                        true => (colors.highlight, colors.foreground),
                        false => (colors.surface, colors.foreground),
                    };
                    let key = div().flex_none().text_color(colors.muted).children(shown.key.clone());
                    let line = row(("row", at).into(), fill, words)
                        .justify_between()
                        .cursor_pointer()
                        .child(div().min_w_0().truncate().child(shown.label.clone()))
                        .child(key)
                        .on_click(cx.listener(move |shell, _, window, cx| {
                            let chosen = match &shell.workspace.controls {
                                Controls::List(menu) => menu.at(at),
                                _ => None,
                            };
                            if let Some(action) = chosen {
                                shell.pane_action(action, window, cx);
                            }
                        }));
                    lines.push(line.into_any_element());
                }
                lines
            }
        };
        let left = f32::from(area.x).min((laid_width(laid) - NARROWEST).max(0.));
        let menu = div()
            .id("pane-menu")
            .occlude()
            .absolute()
            .left(px(left))
            .top(px(f32::from(area.y)))
            .min_w(px(NARROWEST))
            .max_w(px(WIDEST))
            .max_h(px(f32::from(area.height)).max(px(240.)))
            .overflow_y_scroll()
            .bg(colors.surface)
            .border_1()
            .border_color(colors.border)
            .flex()
            .flex_col()
            .children(lines)
            .on_mouse_down_out(cx.listener(|shell, _, window, cx| {
                if matches!(shell.workspace.controls, Controls::List(_)) {
                    shell.reset_controls();
                    shell.give_keys(window, cx);
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        Some(menu.into_any_element())
    }
}

/// How wide the panes' room is, as the layout spans it.
fn laid_width(laid: &PaneLayout) -> f32 {
    laid.panes.iter().map(|(_, area)| f32::from(area.x + area.width)).fold(0., f32::max)
}
