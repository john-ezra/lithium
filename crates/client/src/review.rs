//! Reviewing what an agent asks of the user, apart from drawing, so that every app answers alike: which request asks
//! now and which wait their turn, what an approval offers and what each of its responses sends, a call of questions
//! answered together, in [`question`], a project secret as it is typed into a private request, in [`secret`], the
//! answers begun and kept while the user looks elsewhere, and the words of all of them.
//!
//! A review belongs to one request. Each request needs its own review, which opens with nothing selected, and leaving
//! it keeps only the user's work, never a highlighted action: a response selected for one request can never answer
//! another, and nothing is answered against a request that changed under the user.

pub mod question;
pub mod secret;

use crate::agents::agent_name;
use crate::confirm::{self, bare};
use crate::daemons::Under;
use crate::data::{
    Answer, Item, ItemId, ItemState, PrivateRequest, Question, Reply, SendId, Thread, ThreadId, ThreadOutline,
};
use crate::keys::{Hint, KeyCode, Press};
use crate::machine::{Machine, ThreadAt};
pub use question::{Act, Call, Outcome, Row};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// The oldest request still open in the thread; the others wait their turn.
pub fn asking(thread: &Thread) -> Option<&Item> {
    thread.asks().next()
}

/// The request or question as it still stands open, by whichever is held of its thread.
pub(crate) fn asked(copy: Option<&Thread>, outline: Option<&ThreadOutline>, id: ItemId) -> Option<Item> {
    let open = copy.into_iter().flat_map(Thread::asks).chain(outline.into_iter().flat_map(|outline| &outline.asks));
    open.into_iter().find(|item| item.id == id).cloned()
}

/// What the thread asks privately, by whichever is held of it.
pub(crate) fn asked_privately(copy: Option<&Thread>, outline: Option<&ThreadOutline>) -> Option<Box<PrivateRequest>> {
    let own = copy.and_then(|thread| thread.private_request.as_ref());
    own.or_else(|| outline?.private_request.as_ref()).cloned()
}

/// The questions without a reply, with where the first of them is among the call's.
pub fn unanswered(item: &Item) -> Option<(u32, &[Question])> {
    let questions = item.questions.as_ref()?;
    let (first, _) = questions.next()?;
    Some((first, &questions.asked[first as usize..]))
}

/// What asks in a thread under the one shown, at any depth.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelegatedRequest {
    pub thread: ThreadId,
    pub title: String,
    /// The first that asks in it.
    pub item: Item,
    /// The turn it asks in, which dismissing a question interrupts.
    pub turn: Option<ItemId>,
}

/// A private request of a thread under the one shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelegatedPrivate {
    pub thread: ThreadId,
    pub id: SendId,
    /// The task's title and the request's.
    pub title: String,
}

/// What asks in the unended tasks under a thread, which it asks on its page: of `under`, the threads delegated from it
/// at any depth that the library follows, the first request of each, and the first private request of one that has no
/// other.
pub(crate) fn delegated(under: impl IntoIterator<Item = Under>) -> (Vec<DelegatedRequest>, Option<DelegatedPrivate>) {
    let mut delegated = Vec::new();
    let mut private = None;
    for (thread, outline) in under {
        let Some(outline) = outline else { continue };
        let title = agent_name(&outline.title);
        if let Some(item) = outline.asks.first() {
            let (title, item) = (title.to_owned(), item.clone());
            delegated.push(DelegatedRequest { thread, title, item, turn: outline.running_turn });
        } else if private.is_none()
            && let Some(request) = &outline.private_request
        {
            let title = format!("{title} · {}", request.prompt.title);
            private = Some(DelegatedPrivate { thread, id: request.id, title });
        }
    }
    (delegated, private)
}

/// What Review opens: a request of a thread, reviewed where it asks, or a private request, which has a dialog of its
/// own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewTarget {
    Item(ThreadId, ItemId),
    Private(ThreadAt, SendId),
}

/// How a request reads in the conversation, before and after its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowSaid {
    pub mark: &'static str,
    /// Empty where nothing follows.
    pub after: &'static str,
    /// It asks now, so its mark stands out; every other state is muted.
    pub asks: bool,
}

impl RowSaid {
    const ASKS: Self = Self { mark: "?", after: "asking", asks: true };
    const WAITS: Self = Self { mark: "?", after: "waits its turn", asks: false };

    fn ended(mark: &'static str) -> Self {
        Self { mark, after: "", asks: false }
    }
}

/// An approval's row: asking where it is the request reviewed now, waiting its turn while it is open, and else how it
/// was answered.
pub fn approval_row(item: &Item, asking: bool) -> RowSaid {
    match item.state {
        ItemState::Open if asking => RowSaid::ASKS,
        ItemState::Open => RowSaid::WAITS,
        ItemState::Complete | ItemState::Failed => {
            RowSaid::ended(match item.request.as_ref().and_then(|request| request.answer.as_ref()) {
                Some(Answer::Allow) => "Allowed:",
                Some(Answer::AllowForSession) => "Allowed for the session:",
                Some(Answer::Deny | Answer::DenyWith(_)) => "Denied:",
                None => "Not answered:",
            })
        }
    }
}

/// The row of the question at `at` of a call, with its reply where it has one. Questions that ended without a reply to
/// each say each was not answered, since the agent then had none of the replies.
pub fn question_row(item: &Item, at: usize, asking: bool) -> (RowSaid, Option<&Reply>) {
    let reply = item.questions.as_ref().and_then(|questions| questions.replies.get(at));
    let reply = reply.filter(|_| item.state != ItemState::Failed);
    let said = match (item.state, reply) {
        (_, Some(_)) => RowSaid::ended("Answered:"),
        (ItemState::Open, None) if asking => RowSaid::ASKS,
        (ItemState::Open, None) => RowSaid::WAITS,
        (_, None) => RowSaid::ended("Not answered:"),
    };
    (said, reply)
}

/// A response an approval can take, each a button of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Once,
    Session,
    Deny,
    /// Denied with words of the user's own, which a line of its own takes.
    Feedback,
}

impl Decision {
    /// Those the provider accepts for the request, in the order they are offered.
    pub fn choices(item: &Item) -> Vec<Self> {
        let takes = item.request.as_ref().map(|request| request.takes).unwrap_or_default();
        [
            Some(Self::Once),
            Some(Self::Deny),
            takes.session.then_some(Self::Session),
            takes.words.then_some(Self::Feedback),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Once => "Allow once",
            Self::Session => "Allow for session",
            Self::Deny => "Deny",
            Self::Feedback => "Deny with feedback",
        }
    }
}

/// An approval as the user answers it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Approval {
    pub choices: Vec<Decision>,
    /// None until the user moves, so that no response is taken without being chosen.
    pub selected: Option<usize>,
    /// While the user writes why it is denied.
    pub writing: bool,
}

impl Approval {
    pub fn new(item: &Item) -> Self {
        Self { choices: Decision::choices(item), ..Self::default() }
    }

    /// The keys of the approval as it stands.
    pub fn hints(&self) -> Vec<Hint> {
        match self.writing {
            true => vec![Hint::control("enter", "send denial"), Hint::control("esc", "back")],
            false => confirm::KEYS.to_vec(),
        }
    }
}

/// Where the user writes why an approval is denied.
pub const WHY_DENY: &str = "Why deny this request?";

/// Where the user writes an answer of their own to a question.
pub const OWN_ANSWER: &str = "Type your own answer";

/// How a question's answer shows on the review of a call where it has none.
pub const NOT_ANSWERED: &str = "not answered";

/// Opencode's name for the review's tab.
pub const SUBMIT: &str = "Submit";

/// Under the preview of an approval's details stored cut short, until they are read whole.
pub const PREVIEW_ONLY: &str = "… preview";

/// Under the preview while the details are read whole.
pub const LOADING: &str = "Loading details…";

/// Under the preview where reading the details whole failed, `why` in words for the user.
pub fn load_failed(why: &str) -> String {
    format!("Load failed: {why}")
}

/// After an approval's own keys, those of its details: Ctrl+PageDown reads them whole where they are stored cut short,
/// and else pages through them, with Ctrl+PageUp, where they are longer than their room.
pub fn paging_hints(cut_short: bool, longer: bool) -> Vec<Hint> {
    match (cut_short, longer) {
        (true, _) => vec![Hint::control("ctrl+pagedown", "load")],
        (false, true) => vec![Hint::control("ctrl+pageup", "back"), Hint::control("ctrl+pagedown", "more")],
        (false, false) => Vec::new(),
    }
}

/// Where it is a task's, what asks is named by the task's title before this.
pub fn waiting(kind: &Answering) -> &'static str {
    match kind {
        Answering::Approval(_) => "Approval waiting",
        Answering::Question(_) => "Question waiting",
    }
}

/// What a private request is called, where it waits and in its dialog.
pub const PRIVATE_REQUEST: &str = "Private request";

/// In a private request's dialog, once nothing is left to answer.
pub const PRIVATE_ENDED: &str = "This request has ended or the machine is offline.";

/// In the field of a private request that asks for a secret, while it is empty.
pub const PASTE_SECRET: &str = "Paste or type the secret";

/// The keys of a private request that asks for a secret.
pub const SECRET_KEYS: [Hint; 2] = [Hint::control("enter", "save"), Hint::control("esc", "decline")];

/// The choices of a private request that asks for no secret, the safe one first.
pub const PRIVATE_CHOICES: [&str; 2] = ["Decline", "Approve"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answering {
    Approval(Approval),
    /// Made anew whenever another call asks, or the thread takes a reply to one of its questions.
    Question(Call),
}

/// The request that asks now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Open {
    /// The one shown, or one under it.
    pub thread: ThreadId,
    pub item: ItemId,
    /// As it was when the review began to follow it. Nothing is answered once the request no longer reads so.
    pub shown: Item,
    pub reviewing: bool,
    pub answering: Answering,
}

/// What the user had begun of the answer to a request, kept while they look elsewhere and given back while the request
/// is unchanged. Shared by every view that reviews, so that the answer follows the request wherever it shows.
#[derive(Clone, Default)]
pub struct Answers(Rc<RefCell<HashMap<(ThreadAt, ItemId), Saved>>>);

struct Saved {
    request: Item,
    answer: Partial,
}

enum Partial {
    Questions(Call),
    Feedback(String),
}

impl Answers {
    /// Whether any answer is kept unsent.
    pub fn pending(&self) -> bool {
        !self.0.borrow().is_empty()
    }

    /// The threads with an answer kept for a request they still ask unchanged; the rest are let go.
    /// `asked` gives a request as its thread still asks it.
    pub fn owners(&self, asked: impl Fn(ThreadAt, ItemId) -> Option<Item>) -> Vec<ThreadAt> {
        let mut saved = self.0.borrow_mut();
        saved.retain(|(at, id), draft| asked(*at, *id).as_ref() == Some(&draft.request));
        saved.keys().map(|(at, _)| *at).collect()
    }
}

/// What a key or a click did to the review, for the app to carry out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reviewed {
    /// Not the review's: the line the user writes in types it.
    Passed,
    Taken,
    /// The line the user writes in holds these words, as the user's own answer is begun or taken up again.
    Writes(String),
    /// The permission request `item` of `thread` answered.
    Answers {
        thread: ThreadId,
        item: ItemId,
        answer: Answer,
    },
    /// The questions of `item` of `thread` replied to in order from `first`.
    Replies {
        thread: ThreadId,
        item: ItemId,
        first: u32,
        replies: Vec<Reply>,
    },
    /// The turn of `thread` interrupted, which dismisses the question it asks.
    Interrupts {
        thread: ThreadId,
        turn: ItemId,
    },
    /// The approval's details a page on, or back: where they are stored cut short, on reads them whole first.
    Pages {
        on: bool,
    },
}

impl Reviewed {
    /// Whether it sends something to the thread's daemon, which ends the review.
    pub fn sends(&self) -> bool {
        matches!(self, Self::Answers { .. } | Self::Replies { .. } | Self::Interrupts { .. })
    }
}

/// What following the thread changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Followed {
    /// Another request asks, or the one that asked changed: the review began afresh, and the line the user writes in is
    /// to be emptied.
    pub renewed: bool,
    /// Of this thread, the request that asked before and the one that asks now, where they differ: their rows say
    /// whether they ask or wait.
    pub rows: [Option<ItemId>; 2],
}

/// The review of what asks in one thread, and in the tasks under it. The words the user writes, for feedback or an
/// answer of their own, are held by the app's line and handed in as `line` wherever they count.
pub struct Review {
    asking: Option<Open>,
    /// Includes what asks in the tasks' own tasks, at any depth.
    delegated: Vec<DelegatedRequest>,
    delegated_private: Option<DelegatedPrivate>,
    machine: Machine,
    answers: Answers,
}

impl Review {
    /// Of a thread on `machine`, keeping unsent answers in `answers`.
    pub fn new(machine: Machine, answers: Answers) -> Self {
        Self { asking: None, delegated: Vec::new(), delegated_private: None, machine, answers }
    }

    pub fn asking(&self) -> Option<&Open> {
        self.asking.as_ref()
    }

    /// The request that asks as the thread holds it now, a later copy of which may read otherwise than the one shown.
    pub fn current<'a>(&'a self, thread: &'a Thread) -> Option<(&'a Open, &'a Item)> {
        let asking = self.asking.as_ref()?;
        let request = if asking.thread == thread.id {
            thread.items.iter().find(|item| item.id == asking.item)?
        } else {
            &self.delegated.iter().find(|d| d.thread == asking.thread && d.item.id == asking.item)?.item
        };
        Some((asking, request))
    }

    /// The request that asks, where it still reads as it was shown.
    pub fn validated<'a>(&'a self, thread: &'a Thread) -> Option<&'a Open> {
        let (asking, item) = self.current(thread)?;
        (&asking.shown == item).then_some(asking)
    }

    /// The request that asks now: the thread's own oldest, or else that of the first task under it. Where it is another
    /// than before, or reads otherwise, the review leaves what was begun, keeping the user's work, and begins afresh.
    pub fn follow(&mut self, thread: &Thread, line: &str) -> Followed {
        let own = asking(thread).map(|item| (thread.id, item));
        let now = own.or_else(|| self.delegated.first().map(|d| (d.thread, &d.item)));
        let before = self.pending();
        let after = now.map(|(id, item)| (id, item.id));
        let renewed =
            before != after || self.asking.as_ref().zip(now).is_some_and(|(asking, (_, item))| &asking.shown != item);
        if renewed {
            let now = now.map(|(id, item)| (id, item.clone()));
            self.leave(line);
            self.asking = now.map(|(thread, item)| {
                let answering = match unanswered(&item) {
                    Some((_, questions)) => Answering::Question(Call::new(questions.len())),
                    None => Answering::Approval(Approval::new(&item)),
                };
                Open { thread, item: item.id, shown: item, reviewing: false, answering }
            });
        }
        let rows = match before == after {
            true => [None, None],
            false => [before, after].map(|row| row.filter(|(id, _)| *id == thread.id).map(|(_, item)| item)),
        };
        Followed { renewed, rows }
    }

    pub fn delegated(&self) -> &[DelegatedRequest] {
        &self.delegated
    }

    /// What asks in the tasks under the thread, each the first that asks in its task. Says whether that changed
    /// anything, after which the review follows the thread again.
    pub fn set_delegated(&mut self, delegated: Vec<DelegatedRequest>, private: Option<DelegatedPrivate>) -> bool {
        let changed = self.delegated != delegated || self.delegated_private != private;
        self.delegated = delegated;
        self.delegated_private = private;
        changed
    }

    /// The thread and item of the request that asks.
    pub fn pending(&self) -> Option<(ThreadId, ItemId)> {
        self.asking.as_ref().map(|r| (r.thread, r.item))
    }

    /// The private request waiting, the thread's own or a task's: its thread, its id and its title.
    pub fn private<'a>(&'a self, thread: &'a Thread) -> Option<(ThreadId, SendId, &'a str)> {
        if let Some(request) = &thread.private_request {
            return Some((thread.id, request.id, &request.prompt.title));
        }
        let delegated = self.delegated_private.as_ref()?;
        Some((delegated.thread, delegated.id, &delegated.title))
    }

    /// What Review opens: the request that asks, and else a private request.
    pub fn target(&self, thread: &Thread) -> Option<ReviewTarget> {
        if let Some((thread, item)) = self.pending() {
            return Some(ReviewTarget::Item(thread, item));
        }
        let (owner, id, _) = self.private(thread)?;
        Some(ReviewTarget::Private(ThreadAt::new(self.machine, owner), id))
    }

    /// The review opens on the request that asks, with nothing selected and with what the user had begun of its answer
    /// while it is unchanged. The words the line the user writes in starts with, or `None` where nothing asks.
    pub fn start(&mut self) -> Option<String> {
        let request = self.asking.as_mut()?;
        let key = (ThreadAt::new(self.machine, request.thread), request.item);
        let saved = self.answers.0.borrow_mut().remove(&key);
        let mut line = String::new();
        if let Some(saved) = saved.filter(|saved| saved.request == request.shown) {
            match saved.answer {
                Partial::Questions(call) => request.answering = Answering::Question(call),
                Partial::Feedback(words) => line = words,
            }
        }
        request.reviewing = true;
        Some(line)
    }

    pub fn reviewing(&self) -> bool {
        self.asking.as_ref().is_some_and(|asking| asking.reviewing)
    }

    /// The review closes without answering, keeping what the user wrote or picked, and nothing selected.
    pub fn leave(&mut self, line: &str) {
        let Some(request) = self.asking.as_mut().filter(|request| request.reviewing) else { return };
        request.reviewing = false;
        let answer = match &mut request.answering {
            Answering::Question(call) => {
                call.pause(line);
                call.begun().then(|| Partial::Questions(call.clone()))
            }
            Answering::Approval(approval) => {
                approval.selected = None;
                approval.writing = false;
                (!line.is_empty()).then(|| Partial::Feedback(line.to_owned()))
            }
        };
        if let Some(answer) = answer {
            let key = (ThreadAt::new(self.machine, request.thread), request.item);
            self.answers.0.borrow_mut().insert(key, Saved { request: request.shown.clone(), answer });
        }
    }

    /// Whether the user writes in the line: feedback, or an answer of their own.
    pub fn writing(&self) -> bool {
        self.asking.as_ref().is_some_and(|asking| match &asking.answering {
            Answering::Approval(approval) => approval.writing,
            Answering::Question(call) => call.writing(),
        })
    }

    /// Whether the review holds an answer begun, which leaving would keep.
    pub fn answering(&self, line: &str) -> bool {
        self.reviewing()
            && (!line.is_empty()
                || matches!(&self.asking, Some(Open { answering: Answering::Question(call), .. }) if call.begun()))
    }

    /// The task's title where what asks is a task's.
    pub fn asker(&self, asking: &Open) -> Option<String> {
        let delegated = self.delegated.iter().find(|delegated| delegated.thread == asking.thread);
        delegated.map(|delegated| delegated.title.clone())
    }

    /// What the line above the message box says of the request while it waits.
    pub fn summary(&self, asking: &Open, one_line: impl Fn(&str) -> String) -> String {
        let detail = match &asking.answering {
            Answering::Approval(_) => asking.shown.text.as_str(),
            Answering::Question(_) => unanswered(&asking.shown)
                .and_then(|(_, questions)| questions.first())
                .map_or("", |question| question.text.as_str()),
        };
        let who = self.asker(asking).map(|who| format!("{} · ", one_line(&who))).unwrap_or_default();
        format!("{who}{} · {}", waiting(&asking.answering), one_line(detail))
    }

    /// What the line that says something waits says: of `asking`, the request that asks, or where none does of a private
    /// request.
    pub fn waits(&self, asking: Option<&Open>, thread: &Thread, one_line: impl Fn(&str) -> String) -> Option<String> {
        match (asking, self.private(thread)) {
            (Some(asking), _) => Some(self.summary(asking, one_line)),
            (None, Some((_, _, title))) => Some(format!("{PRIVATE_REQUEST} · {}", one_line(title))),
            (None, None) => None,
        }
    }

    /// The keys of the request as it stands.
    pub fn hints(&self, thread: &Thread) -> Vec<Hint> {
        let Some((asking, item)) = self.current(thread) else { return Vec::new() };
        match &asking.answering {
            Answering::Approval(approval) => approval.hints(),
            Answering::Question(call) => {
                unanswered(item).map(|(_, questions)| question::hints(call, questions)).unwrap_or_default()
            }
        }
    }

    /// The turn that asks what is shown asking.
    fn asking_turn(&self, thread: &Thread) -> Option<ItemId> {
        let asking = self.asking.as_ref()?;
        if asking.thread == thread.id {
            return thread.running_turn;
        }
        self.delegated.iter().find(|delegated| delegated.thread == asking.thread)?.turn
    }

    /// A key while the user reviews, `line` holding what is written. Escape leaves without answering; a key held down
    /// answers nothing.
    pub fn key(&mut self, thread: &Thread, press: &Press, line: &str) -> Reviewed {
        if press.repeat {
            let ours = !self.writing() || press.code == KeyCode::Enter || press.code == KeyCode::Escape;
            return if ours { Reviewed::Taken } else { Reviewed::Passed };
        }
        if bare(press, KeyCode::Escape) {
            self.leave(line);
            return Reviewed::Taken;
        }
        let Some(request) = self.validated(thread) else { return Reviewed::Taken };
        if let Answering::Approval(_) = request.answering
            && let Some(on) = [("ctrl+pageup", false), ("ctrl+pagedown", true)]
                .into_iter()
                .find_map(|(key, on)| press.matches(key).then_some(on))
        {
            return Reviewed::Pages { on };
        }
        let reviewed = match &request.answering {
            Answering::Approval(_) => self.approval_key(press, line),
            Answering::Question(call) => {
                if !call.writing() && press.matches(crate::keys::DISCARD) {
                    let thread_id = request.thread;
                    self.asking_turn(thread)
                        .map_or(Reviewed::Taken, |turn| Reviewed::Interrupts { thread: thread_id, turn })
                } else {
                    let Some((_, questions)) = unanswered(&request.shown) else { return Reviewed::Taken };
                    match call.act_of(press, questions) {
                        Some(act) => self.question_act(act, line),
                        None if call.writing() => Reviewed::Passed,
                        None => Reviewed::Taken,
                    }
                }
            }
        };
        if reviewed.sends() {
            self.leave(line);
        }
        reviewed
    }

    fn approval_key(&mut self, press: &Press, line: &str) -> Reviewed {
        let Some(Open { answering: Answering::Approval(approval), .. }) = &mut self.asking else {
            return Reviewed::Taken;
        };
        if bare(press, KeyCode::Enter) {
            return self.confirm_approval(line);
        }
        if approval.writing {
            return Reviewed::Passed;
        }
        if let Some(at) = confirm::moved(press, approval.selected, approval.choices.len()) {
            approval.selected = Some(at);
        }
        Reviewed::Taken
    }

    /// Enter on the response selected: it is sent, or feedback begins to be written; with feedback written, the denial
    /// is sent with it.
    fn confirm_approval(&mut self, line: &str) -> Reviewed {
        let Some(Open { thread, item, answering: Answering::Approval(approval), .. }) = &mut self.asking else {
            return Reviewed::Taken;
        };
        let answer = if approval.writing {
            if line.trim().is_empty() {
                return Reviewed::Taken;
            }
            Answer::DenyWith(line.to_owned())
        } else {
            match approval.selected.and_then(|at| approval.choices.get(at)) {
                None => return Reviewed::Taken,
                Some(Decision::Once) => Answer::Allow,
                Some(Decision::Deny) => Answer::Deny,
                Some(Decision::Session) => Answer::AllowForSession,
                Some(Decision::Feedback) => {
                    approval.writing = true;
                    return Reviewed::Taken;
                }
            }
        };
        Reviewed::Answers { thread: *thread, item: *item, answer }
    }

    fn question_act(&mut self, act: Act, line: &str) -> Reviewed {
        let Some(Open { thread, item, shown, answering: Answering::Question(call), .. }) = &mut self.asking else {
            return Reviewed::Taken;
        };
        let Some((first, questions)) = unanswered(shown) else { return Reviewed::Taken };
        match call.act(questions, act, line) {
            Outcome::Kept => Reviewed::Taken,
            Outcome::Writes(words) => Reviewed::Writes(words),
            Outcome::Sends(replies) => Reviewed::Replies { thread: *thread, item: *item, first, replies },
        }
    }

    /// A click on the button or row at `at`: on an approval's button it selects it, or, already selected, chooses it;
    /// on a question's row it marks it, or, already marked, picks it.
    pub fn point(&mut self, thread: &Thread, at: usize, line: &str) -> Reviewed {
        if self.validated(thread).is_none() {
            return Reviewed::Taken;
        }
        let Some(asking) = self.asking.as_mut() else { return Reviewed::Taken };
        let reviewed = match &mut asking.answering {
            Answering::Approval(approval) => {
                if approval.selected != Some(at) {
                    approval.selected = Some(at);
                    return Reviewed::Taken;
                }
                self.confirm_approval(line)
            }
            Answering::Question(call) => {
                let act = if call.mark() == Some(at) { Act::Select(at) } else { Act::Mark(at) };
                self.question_act(act, line)
            }
        };
        if reviewed.sends() {
            self.leave(line);
        }
        reviewed
    }
}
