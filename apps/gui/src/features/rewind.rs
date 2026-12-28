//! Edit from here, Alt+E: a message of the chat the user is in to go back to before, its words returning to the box, with
//! the edits since undone too where the user says so. Which messages, what is asked and what the box then holds are
//! the client library's, in [`lithium_client::rewind`], as the terminal interface's are; this lists the messages and
//! asks the shell to confirm.

use crate::daemons::{Daemons, Link};
use crate::dialog;
use crate::feature::{Ask, Confirmation, Feature, Heard, KeyState, Opening, Place, View};
use crate::keys::{Command, DialogKind, Hint, Owner};
use crate::shown::Showing;
use gpui::{App, Context, EventEmitter, FocusHandle, IntoElement, Keystroke, Render, UniformListScrollHandle, Window};
use lithium_client::client::{Notice, Outcome, Ticket};
use lithium_client::data::ItemId;
use lithium_client::machine::ThreadAt;
use lithium_client::response::Response;
use lithium_client::response::thread::ThreadResponse;
use lithium_client::rewind::{self, SAID, TITLE};
use lithium_client::unsent::DraftOf;

pub struct Rewind {
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    follow: bool,
    /// The thread whose messages it lists, as its chat showed it when put up, and whether its edits can be undone too.
    thread: Option<(ThreadAt, bool)>,
    messages: Vec<(ItemId, String)>,
    cursor: usize,
    /// The message the confirmation asks about.
    asking: Option<ItemId>,
    /// Each rewind asked for, with its thread and the words that return to its box.
    asked: Vec<(Ticket, ThreadAt, String)>,
}

impl Rewind {
    /// The cursor's message is asked about, as Enter or a click on it asks.
    fn review(&mut self, cx: &mut Context<Self>) {
        let (Some((_, reverts)), Some((message, _))) = (self.thread, self.messages.get(self.cursor)) else { return };
        self.asking = Some(*message);
        cx.emit(Ask::Confirm(Confirmation::new(TITLE, SAID, rewind::choices(reverts))));
    }

    fn clicked(&mut self, at: usize, cx: &mut Context<Self>) {
        match at == self.cursor {
            true => self.review(cx),
            false => self.cursor = at,
        }
        cx.notify();
    }

    /// As the terminal's: once rewound the words return to the box, after what it held; refused, the thread is told
    /// why; and where the link dropped first, the words return all the same, as nothing says the rewind was not done.
    fn answered(&mut self, at: usize, outcome: &Outcome, cx: &mut Context<Self>) {
        let (thread, prompt) = match outcome {
            Outcome::Response(Response::Thread(ThreadResponse::Rewound)) | Outcome::Dropped => {
                let (_, thread, prompt) = self.asked.remove(at);
                (thread, prompt)
            }
            Outcome::Response(Response::Thread(ThreadResponse::NotRewound(reason))) => {
                let (_, thread, _) = self.asked.remove(at);
                return cx.emit(Ask::Tell(thread, rewind::refused(&crate::look::one_line(reason))));
            }
            _ => return,
        };
        let daemons = Daemons::global(cx);
        let of = DraftOf::Thread(thread);
        if let Some(client) = daemons.client() {
            client.type_into(of, rewind::returned(&daemons.snapshot().draft(of).shown(), prompt));
        }
        if matches!(outcome, Outcome::Dropped) {
            cx.emit(Ask::Tell(thread, rewind::DROPPED.to_owned()));
        }
    }
}

impl EventEmitter<Ask> for Rewind {}

impl View for Rewind {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Rewind)];

    fn available(&self, _command: Command, cx: &App) -> bool {
        let Some(at) = Showing::global(cx).chat(cx).thread() else { return false };
        let daemons = Daemons::global(cx);
        let Some(of) = daemons.snapshot().thread(at) else { return false };
        let reachable = daemons.link() == Link::Linked && of.follows();
        rewind::available(&of.thread(), reachable, of.rewinding())
    }

    fn why_not(&self, _command: Command, cx: &App) -> Option<&'static str> {
        let daemons = Daemons::global(cx);
        let of = daemons.snapshot().thread(Showing::global(cx).chat(cx).thread()?)?;
        let reachable = daemons.link() == Link::Linked && of.follows();
        reachable.then(|| rewind::why_not(&of.thread(), of.rewinding())).flatten()
    }

    fn run(&mut self, _command: Command, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Rewind)));
    }

    /// The chat's messages, the cursor on the last.
    fn opened(&mut self, _opening: &Opening, window: &mut Window, cx: &mut Context<Self>) {
        let at = Showing::global(cx).chat(cx).thread();
        let thread = at.and_then(|at| Daemons::global(cx).snapshot().thread(at)).map(|of| of.thread());
        self.thread = at.zip(thread.as_ref().map(|thread| rewind::reverts(thread)));
        self.messages = thread.as_ref().map(|thread| rewind::messages(thread)).unwrap_or_default();
        self.scroll = UniformListScrollHandle::new();
        (self.cursor, self.asking, self.follow) = (self.messages.len().saturating_sub(1), None, true);
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if keystroke.modifiers.modified() {
            return false;
        }
        let last = self.messages.len().saturating_sub(1);
        match keystroke.key.as_str() {
            "escape" => cx.emit(Ask::Close),
            "up" => self.cursor = self.cursor.saturating_sub(1),
            "down" => self.cursor = (self.cursor + 1).min(last),
            "enter" => self.review(cx),
            _ => return false,
        }
        self.follow = true;
        cx.notify();
        true
    }

    fn hints(&self, _cx: &App) -> Vec<Hint> {
        rewind::KEYS.to_vec()
    }

    /// Its key puts it away again.
    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState { opened_by: Some(Command::Rewind), ..KeyState::default() }
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    /// The rewind is asked for only of the message the user confirmed, and only while the dialog still lists it.
    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Confirmed(choice) => {
                let (Some(asked), Some((thread, _))) = (self.asking.take(), self.thread) else { return };
                let Some((message, prompt)) = self.messages.get(self.cursor).filter(|(id, _)| *id == asked) else {
                    return;
                };
                if let Some(client) = Daemons::global(cx).client() {
                    let ticket = client.rewind(thread, *message, choice == 2);
                    self.asked.push((ticket, thread, prompt.clone()));
                }
                cx.emit(Ask::Close);
            }
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) => {
                if let Some(at) = self.asked.iter().position(|(asked, ..)| asked == ticket) {
                    self.answered(at, outcome, cx);
                }
            }
            _ => {}
        }
    }
}

impl Feature for Rewind {
    const PLACE: Place = Place::Dialog;

    fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            follow: false,
            thread: None,
            messages: Vec::new(),
            cursor: 0,
            asking: None,
            asked: Vec::new(),
        }
    }
}

impl Render for Rewind {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let follow = std::mem::take(&mut self.follow);
        let held = (&self.focus, &self.scroll, follow);
        let clicked = |this: &mut Self, at, _: &mut Window, cx: &mut Context<Self>| this.clicked(at, cx);
        dialog::uniform_listing(
            TITLE,
            SAID,
            self.messages.len(),
            |this: &Self, at| this.messages.get(at).map(|(_, text)| text.as_str()),
            self.cursor,
            held,
            clicked,
            cx,
        )
    }
}
