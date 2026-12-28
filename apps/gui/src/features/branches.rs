//! The branch picker: the branches of the new thread's folder, filtered by what is typed, to move the folder to, to
//! make, or to start the new thread's worktree from. What it lists and what a choice takes are the client library's,
//! in [`lithium_client::branches`]; this holds the field typed in, draws the rows, and asks for what was chosen.

use super::chooser::Page;
use crate::choices::{self, Line};
use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, Heard, KeyState, Opening, Place, View};
use crate::keys::{Command, DialogKind, Hint, Owner};
use crate::look::UNIT;
use crate::parts::Icon;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Keystroke, ParentElement,
    Render, ScrollStrategy, Styled, Subscription, UniformListScrollHandle, Window, div,
};
use gpui_component::input::{InputEvent, InputState};
use lithium_client::branches::{self, ASKS, Branches, Chosen, Said};
use lithium_client::chooser::Facts;
use lithium_client::client::{Notice, Outcome, Part, Ticket};
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::response::git::GitResponse;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

pub struct BranchPicker {
    input: Entity<InputState>,
    picking: Branches,
    scroll: UniformListScrollHandle,
    /// Whether the row under the cursor is to scroll into view when next drawn.
    follow: bool,
    /// Each switch asked for and not yet answered, by its ticket, with the folder it moves. Heard after the picker is put
    /// away, as an answer comes then, and the page may since have moved to another folder and switched that too.
    switching: HashMap<Ticket, (Machine, String)>,
    _typed: Subscription,
}

impl BranchPicker {
    /// What the row under the cursor takes is asked for, and the picker goes.
    fn choose(&mut self, cx: &mut Context<Self>) {
        let page = Page::of(None, cx);
        let Some(chosen) = self.picking.choose(branches::listed(&page).as_ref()) else { return };
        let folder = branches::folder(&page);
        let on = page.on();
        let shown = page.shown();
        cx.emit(Ask::Close);
        let Some(client) = Daemons::global(cx).client() else { return };
        match chosen {
            Chosen::Base(branch) if shown.is_none() => client.choose_new_base(branch),
            Chosen::Base(_) => {}
            Chosen::Switch { branch, create } => {
                if let Some(folder) = folder {
                    self.switching.insert(client.switch(on, folder.clone(), branch, create), (on, folder));
                }
            }
        }
    }
}

impl EventEmitter<Ask> for BranchPicker {}

impl View for BranchPicker {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Branches)];

    fn available(&self, _command: Command, cx: &App) -> bool {
        branches::available(&Page::of(None, cx))
    }

    fn run(&mut self, _command: Command, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Branches)));
    }

    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if keystroke.modifiers.modified() {
            return false;
        }
        match keystroke.key.as_str() {
            "escape" => cx.emit(Ask::Close),
            "up" | "down" => {
                let listed = branches::listed(&Page::of(None, cx));
                self.picking.step(listed.as_ref(), keystroke.key == "down");
                self.follow = true;
                cx.notify();
            }
            "enter" => self.choose(cx),
            _ => return false,
        }
        true
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        self.picking.hints()
    }

    /// Its key puts it away again.
    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState { opened_by: Some(Command::Branch), ..KeyState::default() }
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        Some(self.input.focus_handle(cx))
    }

    /// Drawn again as the branches are listed; and where the page still shows the folder switched, its branches are
    /// listed again, as its own has changed and with it what a new worktree may start from, and a refusal is said on
    /// the page.
    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        let Heard::Notice(notice) = heard else { return };
        match notice {
            Notice::Changed(Part::Git | Part::NewThread) => {
                cx.notify();
            }
            Notice::Answered { ticket, outcome, .. } if self.switching.contains_key(ticket) => {
                let (machine, switched) = self.switching.remove(ticket).expect("held, as asked above");
                let Outcome::Response(Response::Git(GitResponse::Switched(done))) = outcome else { return };
                if !branches::still_shows(&Page::of(None, cx), machine, &switched) {
                    return;
                }
                if let Some(client) = Daemons::global(cx).client() {
                    client.ask_branches(machine, switched);
                }
                if let Err(refused) = done {
                    cx.emit(Ask::Note(refused.clone()));
                }
            }
            _ => {}
        }
    }

    fn opened(&mut self, _opening: &Opening, window: &mut Window, cx: &mut Context<Self>) {
        let page = Page::of(None, cx);
        self.picking = Branches::open(&page);
        let (on, folder) = (page.on(), page.new_thread().folder.clone());
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
        (self.scroll, self.follow) = (UniformListScrollHandle::new(), true);
        if let Some(client) = Daemons::global(cx).client() {
            client.ask_branches(on, folder);
        }
        cx.notify();
    }
}

impl Feature for BranchPicker {
    const PLACE: Place = Place::Dialog;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(ASKS));
        let typed = cx.subscribe_in(&input, window, |picker: &mut Self, input, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event {
                picker.picking.typed(&input.read(cx).value());
                picker.follow = true;
                cx.notify();
            }
        });
        Self {
            input,
            picking: Branches::default(),
            scroll: UniformListScrollHandle::new(),
            follow: false,
            switching: HashMap::new(),
            _typed: typed,
        }
    }
}

impl Render for BranchPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let listed = Rc::new(branches::listed(&Page::of(None, cx)));
        let rows = Rc::new(self.picking.rows(listed.as_ref().as_ref()));
        let at = self.picking.at(&rows);
        let note = match self.picking.said(listed.as_ref().as_ref()) {
            Some(Said::Unsaid(reason)) => Some(Line::Refused(reason)),
            Some(said) => Some(Line::Said(said.words().to_owned())),
            None => None,
        };
        let follow = std::mem::take(&mut self.follow);
        let count = rows.len();
        if follow && count > 0 {
            self.scroll.scroll_to_item(at.unwrap_or(0), ScrollStrategy::Nearest);
        }
        let clicked = move |picker: &mut Self, number: usize, _: &mut Window, cx: &mut Context<Self>| {
            let listed = branches::listed(&Page::of(None, cx));
            let Some(row) = picker.picking.rows(listed.as_ref()).into_iter().nth(number) else { return };
            picker.picking.point(row);
            picker.choose(cx);
        };
        let field = dialog::field(Icon::Search, &self.input, cx);
        let has_note = note.is_some();
        let note = note.map(|line| {
            let drawn = choices::draw_line(0, 0, line, |_: &mut Self, _, _, _| {}, cx);
            let box_ = div().flex_none().pt(UNIT).child(drawn);
            if count == 0 { box_.pb(UNIT * 1.5) } else { box_ }
        });
        let list = (count > 0).then(|| {
            let list = dialog::uniform_rows(
                "rows",
                count,
                &self.scroll,
                cx.processor(move |picker: &mut Self, shown: Range<usize>, _window, cx| {
                    let listed_ref = listed.as_ref().as_ref();
                    shown
                        .filter_map(|number| {
                            let row = rows.get(number)?;
                            let (name, badge) = picker.picking.named(row, listed_ref);
                            let beside = badge.map(str::to_owned);
                            Some(choices::choice_row(
                                number,
                                name,
                                String::new(),
                                beside,
                                false,
                                Some(number) == at,
                                clicked,
                                cx,
                            ))
                        })
                        .collect()
                }),
            );
            if has_note { list.pt_0() } else { list }
        });
        dialog::frame(self.picking.title(), None::<&str>, cx).child(field).children(note).children(list)
    }
}
