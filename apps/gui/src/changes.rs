//! The changes pane: the page's thread's changes since it started, or a turn's, and the comments the user writes on
//! their lines for the thread's next message, as the terminal interface's changes pane shows them. What it shows, what
//! its keys do and every word it says are the client library's [`ChangesState`]; this draws it, scrolls it and sends
//! what it asks.
//!
//! Under the shell's bar it says what the changes are of and how many files, then the diff as [`DiffView`] draws it.
//! While a comment is written its field shows at the foot.

use crate::daemons::{Daemons, Link};
use crate::diff_view::{self, DiffView, ShowsDiff};
use crate::feature::{Ask, Heard, KeyState, View};
use crate::keys::{self, Command, Hint, entry_of};
use crate::look::{LINE, Look, MARGIN, SMALL, TEXT, UNIT, note};
use crate::shown::Showing;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, InteractiveElement,
    IntoElement, Keystroke, MouseButton, ParentElement, Render, SharedString, Styled, Subscription, Window, div,
    prelude::FluentBuilder,
};
use gpui_component::input::{Textarea, TextareaState};
use lithium_client::changes::{self, ChangesRequest, ChangesState, Mutation, Mutations, Room};
use lithium_client::client::{Notice, Outcome, Part, Ticket};
use lithium_client::comments;
use lithium_client::diff::{DiffState, Scrolled};
use lithium_client::keys::{PaneKeys, Reach};
use lithium_client::link::DROPPED;
use lithium_client::machine::ThreadAt;
use lithium_client::response::Response;
use lithium_client::response::git::GitResponse;
use lithium_client::unsent::DraftOf;

/// Lines of the comment's field, as the terminal's three inside its border.
const WRITING_LINES: usize = 3;

struct Asked {
    ticket: Ticket,
    /// What shows stays until the answer takes its place.
    quietly: bool,
}

pub struct Changes {
    state: ChangesState,
    focus: FocusHandle,
    /// The latest read.
    asked: Option<Asked>,
    comment: Entity<TextareaState>,
    view: DiffView,
    _given: Subscription,
}

impl EventEmitter<Ask> for Changes {}

/// The page's thread, whose changes show.
fn shown(cx: &App) -> Option<ThreadAt> {
    Showing::global(cx).page().thread()
}

/// Whether the daemon of the page's thread can be reached, and what is said of it where it cannot, as a bar says it.
fn down(cx: &App) -> Option<String> {
    let daemons = Daemons::global(cx);
    let word = daemons.down_word(Showing::global(cx).machine()).map(|(word, _)| word);
    // With no link at all nothing can be read, whatever was last heard of the machine.
    let word = word.or_else(|| matches!(daemons.link(), Link::Down(_)).then_some("disconnected"));
    word.map(str::to_owned)
}

fn mutations(at: ThreadAt, cx: &App) -> Option<Mutations> {
    let snapshot = Daemons::global(cx).snapshot();
    Mutation::under(at, |at| snapshot.thread(at).map(|of| of.thread()), snapshot.delegated(at))
}

impl Changes {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let comment = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder("Add a comment…").auto_grow(WRITING_LINES, WRITING_LINES)
        });
        let focus = cx.focus_handle();
        // While a comment is written, the pane given the keys gives them on to its field.
        let given = cx.on_focus(&focus, window, |changes: &mut Self, window, cx| {
            if changes.state.writes() {
                window.focus(&changes.comment.focus_handle(cx), cx);
            }
        });
        let mut changes = Self {
            state: ChangesState::default(),
            focus,
            asked: None,
            comment,
            view: DiffView::default(),
            _given: given,
        };
        // It reads as it opens, as the terminal's does.
        if let Some(thread) = shown(cx) {
            changes.read(thread, false, window, cx);
        }
        changes
    }

    /// `quietly` for the changes of the thread shown since it started, read again as they show.
    fn read(&mut self, thread: ThreadAt, quietly: bool, window: &mut Window, cx: &mut Context<Self>) {
        let snapshot = Daemons::global(cx).snapshot();
        let turns = snapshot.thread(thread).map(|of| changes::ended_turns(&of.thread())).unwrap_or_default();
        if !quietly {
            self.close_writing(window, cx);
            if self.state.thread() != Some(thread) {
                self.view.afresh();
            }
        }
        let turn = self.state.reading(thread, turns, mutations(thread, cx), quietly);
        self.view.laid_again();
        // The daemon answers only the latest, so an earlier read is no longer waited on.
        self.asked = match Daemons::global(cx).client() {
            Some(client) => Some(Asked { ticket: client.diff_thread(thread, turn), quietly }),
            None => {
                self.state.unanswered(quietly, DROPPED);
                None
            }
        };
        cx.notify();
    }

    /// As the client library's [`ChangesState::stale`] says, once nothing is waited on. Each read waits for the last,
    /// so that through a run of edits each is answered and none overtaken by the next.
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.state.thread().filter(|thread| shown(cx) == Some(*thread) && down(cx).is_none()) else {
            return;
        };
        if self.asked.is_none() && self.state.stale(&mutations(thread, cx)) {
            self.read(thread, true, window, cx);
        }
    }

    /// Only the latest read's answer is taken.
    fn answered(&mut self, ticket: Ticket, outcome: &Outcome, window: &mut Window, cx: &mut Context<Self>) {
        let Some(asked) = self.asked.take_if(|asked| asked.ticket == ticket) else { return };
        match outcome {
            Outcome::Response(Response::Git(GitResponse::Diff(said))) => {
                self.state.answered(asked.quietly, said.as_ref().map_err(String::as_str), diff_view::one_line);
            }
            // What shows stays, and is read again once the link is back.
            Outcome::Dropped | Outcome::NotSent(_) => self.state.unanswered(asked.quietly, DROPPED),
            _ => {
                self.asked = Some(asked);
                return;
            }
        }
        self.view.laid_again();
        self.view.reveal_file(&self.state.diff);
        cx.notify();
        self.refresh(window, cx);
    }

    fn close_writing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.comment.update(cx, |field, cx| field.set_value("", window, cx));
        if self.comment.focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        }
    }

    /// What the pane's key needs of where it shows: how many lines a page is, and the line at the top.
    fn key_room(&self) -> Room {
        Room { wide: self.view.wide(), page: self.view.page(), top: self.view.top() }
    }

    fn asked(&mut self, asks: ChangesRequest, window: &mut Window, cx: &mut Context<Self>) {
        let page = DraftOf::Thread;
        match asks {
            ChangesRequest::Back => cx.emit(Ask::Close),
            ChangesRequest::Read => {
                if let Some(thread) = shown(cx).filter(|_| down(cx).is_none()) {
                    self.read(thread, false, window, cx);
                }
            }
            ChangesRequest::Write => window.focus(&self.comment.focus_handle(cx), cx),
            ChangesRequest::StopWriting => self.close_writing(window, cx),
            // The thread shown is the one whose changes show.
            ChangesRequest::Comment(comment) => {
                self.close_writing(window, cx);
                if let (Some(thread), Some(client)) = (shown(cx), Daemons::global(cx).client()) {
                    client.add_comment(page(thread), comment);
                }
            }
            ChangesRequest::Uncomment(comment) => {
                if let (Some(thread), Some(client)) = (shown(cx), Daemons::global(cx).client()) {
                    client.remove_comment(page(thread), comment);
                }
            }
        }
    }

    /// Those of the draft's comments on the changes shown show under their lines.
    fn follow_comments(&mut self, cx: &App) {
        let Some(thread) = shown(cx) else { return };
        let draft = Daemons::global(cx).snapshot().draft(DraftOf::Thread(thread));
        self.state.show_comments(&comments::of(&draft.contexts));
    }
}

impl ShowsDiff for Changes {
    fn diff_parts(&mut self) -> (&mut DiffView, &DiffState) {
        (&mut self.view, &self.state.diff)
    }

    /// While a comment is written the change holds still, so that the comment stays on the lines it is written on.
    fn click_line(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if !self.state.writes() && self.state.diff.point_line(line) {
            cx.notify();
        }
    }

    fn click_file(&mut self, file: usize, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.state.writes() {
            return;
        }
        self.state.diff.point_file(file);
        self.view.scroll(Scrolled::ToFirst);
        cx.notify();
    }
}

impl View for Changes {
    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(press) = keys::press(keystroke, false) else { return false };
        self.view.lay_out(&self.state.diff, cx);
        let text = self.comment.read(cx).value().to_string();
        let pressed = self.state.key(&press, &text, &self.key_room());
        if let Some(scrolled) = pressed.scroll {
            self.view.scroll(scrolled);
        }
        if self.state.diff.marking() {
            self.view.reveal_mark(&self.state.diff, cx);
        }
        self.view.reveal_file(&self.state.diff);
        if let Some(asks) = pressed.asks {
            self.asked(asks, window, cx);
        }
        if pressed.took {
            cx.notify();
        }
        pressed.took
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        let pane = PaneKeys { kind: Reach::CHANGES, ending: None, holds_keys: self.state.writes(), running: false };
        KeyState { pane: Some(pane), ..KeyState::default() }
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        let reachable = down(cx).is_none();
        let own = self.state.hints(self.view.wide(), self.view.scrolls(), reachable);
        let bindings = keys::bindings(cx);
        let hint = |command: Command| bindings.hint(command, entry_of(command).hint, |_| true);
        let others = match self.state.writes() {
            true => vec![hint(Command::NextPane)],
            false => {
                vec![hint(Command::Threads), hint(Command::Terminal).filter(|_| reachable), hint(Command::NextPane)]
            }
        };
        own.into_iter().chain(others.into_iter().flatten()).collect()
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) => self.answered(*ticket, outcome, window, cx),
            Heard::Notice(Notice::Thread(_) | Notice::Reconnected(_) | Notice::Changed(Part::Machines))
            | Heard::Link => {
                self.refresh(window, cx);
                cx.notify();
            }
            Heard::Notice(Notice::Changed(Part::Drafts)) => cx.notify(),
            _ => {}
        }
    }
}

impl Render for Changes {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.follow_comments(cx);
        let look = Look::global(cx);
        let (colors, sans) = (look.colors, look.sans.clone());
        let status = down(cx).unwrap_or_else(|| self.state.diff.status());
        // What is said is read as prose, in the face the rest of the app is read in; paths and code are monospace.
        let bar = div()
            .font_family(sans)
            .h(LINE + UNIT * 2.)
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap(UNIT * 4.)
            .px(UNIT * 2.)
            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(self.state.title()))
            .child(div().flex_none().text_color(colors.muted).child(status));
        let diff = self.view.draw(&self.state.diff, window, cx);
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .text_size(TEXT)
            .line_height(LINE)
            .text_color(colors.foreground)
            .on_mouse_down(MouseButton::Left, cx.listener(|changes, _, window, cx| window.focus(&changes.focus, cx)))
            .child(bar)
            .child(div().flex_1().min_h_0().child(diff))
            .when(self.state.writes(), |pane| pane.child(self.writing(cx)))
    }
}

impl Changes {
    /// The comment's field, titled with the lines it is on.
    fn writing(&self, cx: &App) -> impl IntoElement {
        let look = Look::global(cx);
        let on: SharedString = format!("Comment on {}", self.state.writing_on()).into();
        div()
            .font_family(look.sans.clone())
            .flex_none()
            .m(UNIT * 2.)
            .p(UNIT * 2.)
            .border_1()
            .border_color(look.colors.border)
            .flex()
            .flex_col()
            .gap(UNIT)
            .child(note(on, cx).text_size(SMALL).truncate())
            .child(Textarea::new(&self.comment).appearance(false))
            .pb(MARGIN / 2.)
    }
}
