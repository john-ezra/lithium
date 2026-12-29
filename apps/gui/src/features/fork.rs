//! Fork from a reply, Ctrl+Alt+E: a reply of the chat the user is in to start a new thread from, carrying on the
//! conversation through that reply's turn. Which replies and what follows are the client library's, in
//! [`lithium_client::fork`], as the terminal interface's are; this lists the replies and asks for the fork.

use crate::daemons::{Daemons, Link};
use crate::dialog;
use crate::feature::{Ask, Feature, Heard, KeyState, Opening, Place, View};
use crate::keys::{Command, DialogKind, Hint, Owner};
use crate::look::one_line;
use crate::shown::Showing;
use gpui::{App, Context, EventEmitter, FocusHandle, IntoElement, Keystroke, Render, ScrollHandle, Window};
use lithium_client::client::{Notice, Outcome, Ticket};
use lithium_client::data::{Action, ItemId};
use lithium_client::fork::{self, SAID, TITLE};
use lithium_client::link::DROPPED;
use lithium_client::machine::ThreadAt;
use lithium_client::response::Response;
use lithium_client::response::thread::ThreadResponse;

pub struct Fork {
    focus: FocusHandle,
    scroll: ScrollHandle,
    follow: bool,
    /// The thread whose replies it lists, as its chat showed it when put up.
    thread: Option<ThreadAt>,
    replies: Vec<(ItemId, String)>,
    cursor: usize,
    asked: Vec<Forking>,
}

/// A fork asked for.
struct Forking {
    ticket: Ticket,
    of: ThreadAt,
    /// The thread whose page the fork takes the place of, where it still shows.
    leaves: ThreadAt,
}

impl Fork {
    /// The cursor's reply is forked from, and the dialog goes.
    fn fork(&mut self, cx: &mut Context<Self>) {
        let (Some(thread), Some((reply, _))) = (self.thread, self.replies.get(self.cursor)) else { return };
        let daemons = Daemons::global(cx);
        let of = daemons.snapshot().thread(thread).filter(|of| of.follows() && daemons.link() == Link::Linked);
        if let (Some(client), Some(of)) = (daemons.client(), of) {
            let leaves = ThreadAt::new(thread.machine, fork::leaves(&of.thread()));
            self.asked.push(Forking { ticket: client.fork_thread(thread, *reply), of: thread, leaves });
        }
        cx.emit(Ask::Close);
    }

    fn clicked(&mut self, at: usize, cx: &mut Context<Self>) {
        match at == self.cursor {
            true => self.fork(cx),
            false => self.cursor = at,
        }
        cx.notify();
    }

    /// The page goes to a fork only from the thread it was forked from, or the one its side chat is beside; else the
    /// library holds it no longer.
    fn answered(&mut self, at: usize, outcome: &Outcome, cx: &mut Context<Self>) {
        let Forking { of, leaves, .. } = self.asked.remove(at);
        let refused = match outcome {
            Outcome::Response(Response::Thread(ThreadResponse::Opened(thread))) => {
                let made = ThreadAt::new(of.machine, *thread);
                match Showing::global(cx).page().thread() == Some(leaves) {
                    true => cx.emit(Ask::Open(made)),
                    false => {
                        if let Some(client) = Daemons::global(cx).client() {
                            client.release(made);
                        }
                    }
                }
                return;
            }
            Outcome::Response(Response::Refused(reason)) => one_line(reason),
            Outcome::Dropped => DROPPED.to_owned(),
            _ => return,
        };
        cx.emit(Ask::Tell(of, fork::refused(&refused)));
    }
}

impl EventEmitter<Ask> for Fork {}

impl View for Fork {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Fork)];

    fn available(&self, _command: Command, cx: &App) -> bool {
        let Some(at) = Showing::global(cx).chat(cx).thread() else { return false };
        let daemons = Daemons::global(cx);
        let Some(of) = daemons.snapshot().thread(at) else { return false };
        fork::available(&of.thread(), daemons.link() == Link::Linked && of.follows())
    }

    fn why_not(&self, _command: Command, cx: &App) -> Option<&'static str> {
        let daemons = Daemons::global(cx);
        let of = daemons.snapshot().thread(Showing::global(cx).chat(cx).thread()?)?;
        (daemons.link() == Link::Linked && of.follows()).then(|| of.thread().refuses(Action::Fork)).flatten()
    }

    fn run(&mut self, _command: Command, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Fork)));
    }

    /// The chat's replies, the cursor on the last.
    fn opened(&mut self, _opening: &Opening, window: &mut Window, cx: &mut Context<Self>) {
        self.thread = Showing::global(cx).chat(cx).thread();
        let thread = self.thread.and_then(|at| Daemons::global(cx).snapshot().thread(at)).map(|of| of.thread());
        self.replies = thread.as_ref().map(|thread| fork::replies(thread)).unwrap_or_default();
        (self.cursor, self.follow) = (self.replies.len().saturating_sub(1), true);
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if keystroke.modifiers.modified() {
            return false;
        }
        let last = self.replies.len().saturating_sub(1);
        match keystroke.key.as_str() {
            "escape" => cx.emit(Ask::Close),
            "up" => self.cursor = self.cursor.saturating_sub(1),
            "down" => self.cursor = (self.cursor + 1).min(last),
            "enter" => self.fork(cx),
            _ => return false,
        }
        self.follow = true;
        cx.notify();
        true
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        fork::KEYS.to_vec()
    }

    /// Its key puts it away again.
    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState { opened_by: Some(Command::Fork), ..KeyState::default() }
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        if let Heard::Notice(Notice::Answered { ticket, outcome, .. }) = heard
            && let Some(at) = self.asked.iter().position(|asked| asked.ticket == *ticket)
        {
            self.answered(at, outcome, cx);
        }
    }
}

impl Feature for Fork {
    const PLACE: Place = Place::Dialog;

    fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            follow: false,
            thread: None,
            replies: Vec::new(),
            cursor: 0,
            asked: Vec::new(),
        }
    }
}

impl Render for Fork {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let held = (&self.focus, &self.scroll, std::mem::take(&mut self.follow));
        let clicked = |this: &mut Self, at, _: &mut Window, cx: &mut Context<Self>| this.clicked(at, cx);
        dialog::listing(TITLE, SAID, &self.replies, self.cursor, held, clicked, cx)
    }
}
