//! The request that asks of the page's thread, or of a side chat's in its pane, between the activity line and the message box, as the terminal interface
//! shows it: while it waits, a line that says what asks and how to review it, which leaves the message box and its
//! draft as they are; once the user reviews it, the request itself in the message box's place, the box's draft kept. An
//! approval shows a button for each response its provider accepts, with feedback written in a line of its own; a
//! question shows its choices and a line for an answer of the user's own. Escape goes back to the draft without
//! answering or stopping the turn. Which request asks, what each key and click does, what answering sends and the
//! answers kept while the user looks elsewhere are the client library's, in [`lithium_client::review`]; this draws them
//! and sends what they say. A private request has a dialog of its own, in [`super::private`].

mod details;
mod drawn;

use crate::daemons::{Daemons, Link};
use crate::feature::{Ask, Feature, Heard, KeyState, Opening, Place, View};
use crate::keys::{self, Command, Hint, Owner, PageLayer, ThreadPane};
use crate::preferences;
use crate::shown::Showing;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Keystroke, Render,
    Subscription, Window,
};
use gpui_component::input::InputState;
use lithium_client::client::{Notice, OfThread, Part};
use lithium_client::machine::ThreadAt;
use lithium_client::review::{self, Answering, Answers, OWN_ANSWER, Open, Review, ReviewTarget, Reviewed, WHY_DENY};
use std::sync::Arc;

pub struct Request {
    focus: FocusHandle,
    /// The thread it reviews for, a side chat's in its pane, or else the page's.
    of: Option<ThreadAt>,
    /// Of its thread, made as it turns to it.
    review: Option<(ThreadAt, Review)>,
    /// What the user began of each answer, kept while they look elsewhere: the app's one store of them, so that an
    /// answer begun in a side chat's pane is there again on the page, and the other way round.
    answers: Answers,
    /// Where the user writes why an approval is denied.
    feedback: Entity<InputState>,
    /// Where the user writes an answer of their own to a question.
    own: Entity<InputState>,
    /// The approval's details, paged and read whole.
    details: details::Details,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Ask> for Request {}

/// The answers begun, by thread, which every request view shares.
#[derive(Default)]
struct Begun(Answers);

impl gpui::Global for Begun {}

impl Request {
    /// Reviews what asks in the thread, as a side chat's pane does.
    pub fn of(at: ThreadAt, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::reviewing(Some(at), window, cx)
    }

    fn reviewing(of: Option<ThreadAt>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let feedback = cx.new(|cx| InputState::new(window, cx).placeholder(WHY_DENY));
        let own = cx.new(|cx| InputState::new(window, cx).placeholder(OWN_ANSWER));
        // Whatever takes the keys from the review, a click elsewhere or a dialog put up, leaves it.
        let left = cx.on_focus_out(&focus, window, |request: &mut Self, _, _, cx| request.left(cx));
        let answers = cx.default_global::<Begun>().0.clone();
        let details = details::Details::default();
        let mut request = Self { focus, of, review: None, answers, feedback, own, details, _subscriptions: vec![left] };
        request.follow(window, cx);
        request
    }

    /// The page's thread as the library holds it.
    fn thread(&self, cx: &App) -> Option<Arc<OfThread>> {
        let (at, _) = self.review.as_ref()?;
        Daemons::global(cx).snapshot().thread(*at)
    }

    /// Whether what asks can be answered: the daemon is linked and follows the thread.
    fn reachable(&self, cx: &App) -> bool {
        Daemons::global(cx).link() == Link::Linked && self.thread(cx).is_some_and(|of| of.follows())
    }

    /// The line the user writes in for what asks: feedback on an approval, or an answer of their own to a question.
    fn line(&self) -> &Entity<InputState> {
        match self.review.as_ref().and_then(|(_, review)| review.asking()) {
            Some(Open { answering: Answering::Question(_), .. }) => &self.own,
            _ => &self.feedback,
        }
    }

    fn written(&self, cx: &App) -> String {
        self.line().read(cx).value().to_string()
    }

    fn set_line(&self, words: String, window: &mut Window, cx: &mut Context<Self>) {
        self.line().update(cx, |line, cx| {
            let end = words.len();
            line.set_value(words, window, cx);
            line.set_selected_range(end..end, cx);
        });
    }

    /// The review follows the page's thread, what asks in it and in the tasks under it. Where the request under review
    /// went or changed, or the daemon can no longer be reached, the review closes without answering and the keys go
    /// back to the draft.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let written = self.written(cx);
        let reviewing = self.review.as_ref().is_some_and(|(_, review)| review.reviewing());
        let at = self.of.or(Showing::global(cx).page().thread());
        if self.review.as_ref().map(|(shown, _)| *shown) != at {
            if let Some((_, review)) = &mut self.review {
                review.leave(&written);
            }
            self.review =
                at.map(|at| (at, Review::new(at.machine, self.answers.clone(), lithium_client::keys::Host::Window)));
            self.details.forget();
            self.set_line(String::new(), window, cx);
        }
        let reachable = self.reachable(cx);
        let Some((at, review)) = &mut self.review else { return cx.notify() };
        let snapshot = Daemons::global(cx).snapshot();
        if let Some(of) = snapshot.thread(*at) {
            let children = snapshot.delegated(*at).into_iter().filter_map(|id| {
                let child = snapshot.thread(ThreadAt::new(at.machine, id))?;
                child.follows().then(|| child.thread())
            });
            let (delegated, private) = review::delegated(children);
            review.set_delegated(delegated, private);
            if review.follow(&of.thread(), &written).renewed {
                self.details.reset();
                for line in [&self.feedback, &self.own] {
                    line.update(cx, |line, cx| line.set_value("", window, cx));
                }
            }
        }
        if !reachable {
            review.leave(&written);
        }
        if reviewing && !review.reviewing() {
            cx.emit(Ask::Close);
        }
        cx.notify();
    }

    /// Review opens what asks: the request, with nothing selected and with what the user began of its answer, or a
    /// private request, in its dialog.
    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(of) = self.thread(cx) else { return };
        let Some((_, review)) = &mut self.review else { return };
        match review.target(&of.thread()) {
            Some(ReviewTarget::Private(thread, id)) => cx.emit(Ask::PutUp(Opening::Private(thread, id))),
            Some(ReviewTarget::Item(..)) => {
                if let Some(line) = review.start() {
                    self.set_line(line, window, cx);
                    self.give_keys(window, cx);
                }
            }
            None => {}
        }
        cx.notify();
    }

    /// The keys go where the review wants them: to the line while the user writes, else to the review, and once it has
    /// closed, back to the draft.
    fn give_keys(&self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.review {
            Some((_, review)) if review.writing() => window.focus(&self.line().focus_handle(cx), cx),
            Some((_, review)) if review.reviewing() => window.focus(&self.focus, cx),
            _ => cx.emit(Ask::Close),
        }
    }

    /// What the review did, carried out: the words of the user's own answer put in its line, and an answer, a reply or
    /// an interruption sent to the thread's daemon. Says whether the review took the key.
    fn carry(&mut self, reviewed: Reviewed, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((at, _)) = &self.review else { return false };
        let machine = at.machine;
        let client = Daemons::global(cx).client();
        match reviewed {
            Reviewed::Passed => return false,
            Reviewed::Taken => {}
            Reviewed::Pages { on } => {
                if let Some(of) = self.thread(cx)
                    && let Some((_, review)) = &self.review
                    && let Some((asking, _)) = review.current(&of.thread())
                    && self.details.page(on, &asking.shown, machine, cx)
                {
                    cx.notify();
                }
                return true;
            }
            Reviewed::Writes(words) => self.set_line(words, window, cx),
            Reviewed::Answers { thread, item, answer } => {
                if let Some(client) = client {
                    client.answer_request(ThreadAt::new(machine, thread), item, answer);
                }
            }
            Reviewed::Replies { thread, item, first, replies } => {
                if let Some(client) = client {
                    client.reply_to_questions(ThreadAt::new(machine, thread), item, first, replies);
                }
            }
            Reviewed::Interrupts { thread, turn } => {
                if let Some(client) = client {
                    client.interrupt_turn(ThreadAt::new(machine, thread), turn);
                }
            }
        }
        self.give_keys(window, cx);
        cx.notify();
        true
    }

    /// A click on an approval's button or a question's row, as the client library takes it.
    fn point(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(of), true) = (self.thread(cx), self.reachable(cx)) else { return };
        let written = self.written(cx);
        let Some((_, review)) = &mut self.review else { return };
        if !review.reviewing() {
            return;
        }
        let reviewed = review.point(&of.thread(), at, &written);
        self.carry(reviewed, window, cx);
    }

    /// Leaving for something else leaves the review, keeping what the user began.
    fn left(&mut self, cx: &mut Context<Self>) {
        let written = self.written(cx);
        if let Some((_, review)) = &mut self.review
            && review.reviewing()
        {
            review.leave(&written);
            cx.notify();
        }
    }
}

/// The threads with an answer begun to a request they still ask unchanged, which the library keeps following while no
/// view shows them, so that the answer is there when one does.
pub fn answering(cx: &App) -> Vec<ThreadAt> {
    let Some(begun) = cx.try_global::<Begun>() else { return Vec::new() };
    let snapshot = Daemons::global(cx).snapshot();
    begun.0.owners(|at| snapshot.thread(at).map(|of| of.thread()))
}

impl View for Request {
    /// Review, of the conversation's commands, which the page's conversation leaves to it.
    const OWNERS: &[Owner] = &[Owner::Conversation];

    fn available(&self, command: Command, cx: &App) -> bool {
        let (Command::Review, Some(of), Some((_, review))) = (command, self.thread(cx), &self.review) else {
            return false;
        };
        self.reachable(cx) && !review.reviewing() && review.target(&of.thread()).is_some()
    }

    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if command == Command::Review && self.available(command, cx) {
            self.start(window, cx);
        }
    }

    fn key_at(&mut self, layer: PageLayer, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if layer != PageLayer::Review {
            return false;
        }
        let (Some(of), Some(press)) = (self.thread(cx), keys::typed(keystroke, false)) else { return true };
        if !self.reachable(cx) {
            return true;
        }
        let written = self.written(cx);
        let Some((_, review)) = &mut self.review else { return true };
        let reviewed = review.key(&of.thread(), &press, &written);
        self.carry(reviewed, window, cx)
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        let reviewing = self.review.as_ref().is_some_and(|(_, review)| review.reviewing());
        KeyState { page: ThreadPane { reviewing, ..ThreadPane::default() }, ..KeyState::default() }
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        match (&self.review, self.thread(cx)) {
            (Some((_, review)), Some(of)) if review.reviewing() => {
                let thread = of.thread();
                let mut hints = review.hints(&thread);
                if let Some((Open { answering: Answering::Approval(_), shown, .. }, _)) = review.current(&thread) {
                    let (cut_short, longer) = self.details.paging(shown);
                    hints.extend(review::paging_hints(cut_short, longer));
                }
                hints
            }
            _ => Vec::new(),
        }
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        match &self.review {
            Some((_, review)) if review.writing() => Some(self.line().focus_handle(cx)),
            _ => Some(self.focus.clone()),
        }
    }

    /// An answer begun to what asks now, or kept for a request the user looked away from.
    fn has_input(&self, cx: &App) -> bool {
        self.answers.pending() || self.review.as_ref().is_some_and(|(_, review)| review.answering(&self.written(cx)))
    }

    /// Of a side chat's, its pane going leaves the review, keeping what the user began.
    fn put_away(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.left(cx);
    }

    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Shown | Heard::Link | Heard::Notice(Notice::Thread(_) | Notice::Changed(Part::Machines)) => {
                self.follow(window, cx);
            }
            Heard::Notice(notice) if self.details.heard(notice) => cx.notify(),
            // It keeps to the lane in force.
            heard if preferences::moved(heard) => cx.notify(),
            _ => {}
        }
    }
}

impl Feature for Request {
    const PLACE: Place = Place::Request;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::reviewing(None, window, cx)
    }
}

impl Render for Request {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Whether the details run past their room is known only once laid out, and the keys line names their paging.
        cx.on_next_frame(window, |request, _, cx| {
            if request.details.measured() {
                cx.notify();
            }
        });
        drawn::request(self, cx)
    }
}
