//! One of the thread's pull requests in a pane, as every app shows it: read through the user's own `gh` by the thread's
//! daemon, and read again by itself. The pane has two faces: the pull request summarized, and its changes as GitHub
//! gives them. On its summary the user acts on it, through the daemon's own steps for the agent's tools.
//!
//! [`PullRequestState`] is what the pane knows: what was read, what it asks and what it is doing, what each of its keys
//! does, what it offers when, and when it reads again, and of its changes, what was read, which page comes next and
//! when it is asked for. What it says is in [`words`]. An app holds the state, sends what
//! it asks, keeps the tickets of what it sent, and draws it. What is written for a comment or a reply is in the app's
//! own field while it is written, and kept here once it is put aside, so that it outlives the pane, as it outlives the
//! terminal's.

pub mod prose;
pub mod words;

use crate::data::{
    Action, Diff, Discussion, MergeMethod, PullRequestAccess, PullRequestAct, PullRequestActOutcome, PullRequestDetail,
    PullRequestSnapshot, PullRequestStanding, PullRequestState as Stands, Remark, Thread, checks_standing,
};
use crate::diff::DiffState;
use crate::keys::{Hint, Press};
use crate::link::UNREACHED;
use crate::palette::Tone;
use crate::panes::PullRequestId;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

/// In seconds, how often an open pull request is read again: sooner while any check runs, or before any has shown.
const RUNNING_EVERY: u64 = 45;
const SETTLED_EVERY: u64 = 60;
/// And one no longer open.
const ENDED_EVERY: u64 = 5 * 60;

/// Nothing is read by itself while the user has been away this long, and on return what was read longer ago than
/// [`AGAIN_AFTER`] is read again.
pub const IDLE_AFTER: u64 = 6 * 60;
const AGAIN_AFTER: u64 = 10;

thread_local! {
    /// The way of merging last chosen is chosen first again, wherever the repository allows it.
    static LAST_METHOD: Cell<Option<MergeMethod>> = const { Cell::new(None) };
    /// What was written and not yet posted, by the pull request and the review thread it replies on, or none for a
    /// comment.
    static DRAFTS: RefCell<HashMap<(PullRequestId, Option<String>), String>> = RefCell::new(HashMap::new());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    Summary,
    Changes,
}

/// What the pane asks of the user, over its keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Prompt {
    /// Which way to merge it, pinned to the head shown when it was asked; `confirming` once the user has
    /// chosen and is asked to confirm.
    Merge { head: String, methods: Vec<MergeMethod>, at: usize, confirming: bool },
    /// Whether to close it.
    Close,
    /// On the review thread it names, or the pull request itself.
    Write(Option<String>),
}

/// What a confirmation asks: the question, what it does where the question does not say (the way of merging chosen,
/// for an app that does not show the ways beside it), and its two buttons, the safe one first; and the act that going
/// on sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirming {
    pub question: String,
    pub says: String,
    pub choices: [&'static str; 2],
    pub act: PullRequestAct,
}

/// What a key asks of the pane's app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// The pull request is read again, and its changes too where they have shown.
    Read,
    /// Its changes, shown for the first time.
    Changes,
    /// Open the first picture, with the others in reading order.
    Images,
    /// The pane closes.
    Close,
    Act(PullRequestAct),
    /// The user is asked to confirm what [`PullRequestState::confirming`] says, and the app hands the answer to
    /// [`PullRequestState::confirmed`].
    Confirm,
    /// The box to write in shows, with the keys, holding `text`.
    Write(String),
    /// The box goes; what it held is kept for when it shows again.
    StopWriting,
}

/// How the summary moves under a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scrolled {
    Up,
    Down,
    PageUp,
    PageDown,
    Top,
    Bottom,
}

/// What a key did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pressed {
    /// Whether it was the pane's: one it does not take, while a box is written in, is the box's to type.
    pub took: bool,
    pub asks: Option<Request>,
    pub scroll: Option<Scrolled>,
    /// The review thread now marked, by its id, to be brought into sight.
    pub reveal: Option<String>,
}

impl Pressed {
    fn took(asks: Option<Request>) -> Self {
        Self { took: true, ..Self::default() }.asking(asks)
    }

    fn asking(mut self, asks: Option<Request>) -> Self {
        self.asks = asks;
        self
    }
}

/// How the last act went, or that it runs, in words and the tone they show in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    pub words: String,
    pub tone: Tone,
}

impl Said {
    fn new(words: impl Into<String>, tone: Tone) -> Self {
        Self { words: words.into(), tone }
    }
}

/// What its keys may do now, each only where it applies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Offered {
    pub write: bool,
    pub merge: bool,
    /// Whether it would be marked ready, or made a draft again.
    pub ready: Option<bool>,
    /// Whether it would be closed, or opened again.
    pub close: Option<bool>,
    pub rerun: bool,
    /// Whether the agent's watch would begin, or end.
    pub watch: Option<bool>,
    /// Whether the marked review thread would be resolved, or opened again.
    pub resolve: Option<bool>,
    /// Whether the discussions not [`kept`] show now.
    pub hidden: Option<bool>,
}

/// The daemon's own readings of the pull request, linked and found on the branch, which it reads apart.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Readings {
    linked: Option<PullRequestSnapshot>,
    found: Option<PullRequestSnapshot>,
}

impl Readings {
    /// What the thread holds of the pull request.
    pub fn of(thread: &Thread, id: PullRequestId) -> Self {
        let snapshot = |link: Option<&crate::data::PullRequestLink>| link.and_then(|link| link.snapshot.clone());
        let linked = thread.pull_requests.iter().find(|link| id.names(link));
        let found = thread.branch_pull_request.as_ref().filter(|link| id.names(link));
        Self { linked: snapshot(linked), found: snapshot(found) }
    }

    /// Those that are not as they were in `was`.
    fn moved_from<'a>(&'a self, was: &'a Self) -> impl Iterator<Item = &'a PullRequestSnapshot> {
        let pairs = [(&self.linked, &was.linked), (&self.found, &was.found)];
        pairs.into_iter().filter_map(|(now, was)| now.as_ref().filter(|now| was.as_ref() != Some(*now)))
    }
}

/// Whether the thread's agent watches the pull request, where the thread can watch it or does; `None` where it cannot.
pub fn watch(thread: &Thread, id: PullRequestId) -> Option<bool> {
    let watching = id.in_thread(thread).is_some_and(|link| link.watching().is_some());
    (watching || thread.allows(Action::Watch)).then_some(watching)
}

/// Whether a discussion shows by default: one not finished, with a remark that is a person's or gives a verdict.
pub fn kept(discussion: &Discussion) -> bool {
    let verdict = |remark: &Remark| matches!(remark.review.as_deref(), Some("APPROVED" | "CHANGES_REQUESTED"));
    !discussion.finished && discussion.remarks.iter().any(|remark| !remark.bot || verdict(remark))
}

/// The discussions shown, newest first, leaving out those not [`kept`] until asked for `all`: bots' remarks that
/// give no verdict, and resolved threads and dismissed reviews.
pub fn shown(read: &PullRequestDetail, all: bool) -> impl Iterator<Item = &Discussion> {
    read.discussions.iter().filter(move |discussion| all || kept(discussion)).rev()
}

/// What was written on the pull request, `on` a review thread or none, put aside; nothing for nothing written.
fn keep(id: PullRequestId, on: Option<String>, text: &str) {
    DRAFTS.with_borrow_mut(|drafts| match text.trim().is_empty() {
        true => drop(drafts.remove(&(id, on))),
        false => drop(drafts.insert((id, on), text.to_owned())),
    });
}

pub struct PullRequestState {
    id: PullRequestId,
    face: Face,
    read: Option<PullRequestDetail>,
    pub prose: prose::Prose,
    /// Why the last read gave nothing, in words for the user.
    failed: Option<String>,
    /// In seconds since the Unix epoch.
    asked_at: u64,
    asking: Option<Prompt>,
    /// The act sent and not yet answered.
    acting: Option<PullRequestAct>,
    said: Option<Said>,
    /// The review thread marked, by its id, which a reply or a resolve acts on.
    marked: Option<String>,
    /// Whether the discussions not [`kept`] show.
    all: bool,
    /// Once its changes have first shown.
    reads_changes: bool,
    /// Its changes, as its changes face shows them.
    pub diff: DiffState,
    /// The page after the files of its changes read, where they come a page at a time, and whether it was asked for.
    more: Option<(u32, bool)>,
    /// The daemon's readings it last weighed against its own.
    weighed: Readings,
}

/// Which read of a pull request's changes an answer is to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangesRead {
    /// Of the first page, which reads them anew.
    First,
    /// Of the page that follows those read.
    More,
}

impl PullRequestState {
    pub fn new(id: PullRequestId) -> Self {
        Self {
            id,
            face: Face::Summary,
            read: None,
            prose: prose::Prose::default(),
            failed: None,
            asked_at: 0,
            asking: None,
            acting: None,
            said: None,
            marked: None,
            all: false,
            reads_changes: false,
            diff: DiffState::default(),
            more: None,
            weighed: Readings::default(),
        }
    }

    pub fn id(&self) -> PullRequestId {
        self.id
    }

    pub fn face(&self) -> Face {
        self.face
    }

    pub fn read(&self) -> Option<&PullRequestDetail> {
        self.read.as_ref()
    }

    pub fn failed(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    pub fn prompt(&self) -> Option<&Prompt> {
        self.asking.as_ref()
    }

    pub fn said(&self) -> Option<&Said> {
        self.said.as_ref()
    }

    pub fn marked(&self) -> Option<&str> {
        self.marked.as_deref()
    }

    pub fn all(&self) -> bool {
        self.all
    }

    pub fn standing(&self) -> Option<PullRequestStanding> {
        self.read.as_ref().map(PullRequestDetail::standing)
    }

    pub fn title(&self) -> Option<&str> {
        self.read.as_ref().map(|read| read.title.as_str())
    }

    /// Whether a box is written in, which takes every key it is offered but the pane's own.
    pub fn writes(&self) -> bool {
        matches!(self.asking, Some(Prompt::Write(_)))
    }

    /// Whether it asks something of the user, and so holds the keys a pane would let past.
    pub fn holds_keys(&self) -> bool {
        self.asking.is_some()
    }

    /// Whether anything is written and not posted, in the box (`text`) or put aside.
    pub fn has_input(&self, text: &str) -> bool {
        let id = self.id;
        DRAFTS.with_borrow(|drafts| drafts.keys().any(|(of, _)| *of == id)) || self.writes() && !text.is_empty()
    }

    /// The review threads drawn, by their ids, in the order drawn.
    pub fn threads(&self) -> Vec<String> {
        let Some(read) = &self.read else { return Vec::new() };
        shown(read, self.all).filter_map(|discussion| discussion.id.clone()).collect()
    }

    /// It is read: asked for at `now`, in seconds since the Unix epoch.
    pub fn asked(&mut self, now: u64) {
        self.asked_at = now;
    }

    /// The answer to the latest read, which then says whether to read the changes again: they have been read, and the
    /// pull request has changed since it was last read, by its time of change. One that failed leaves an earlier read
    /// in place. `line` puts outside text on one line.
    pub fn answered(&mut self, said: Result<&PullRequestDetail, &str>, line: &dyn Fn(&str) -> String) -> bool {
        match said {
            Ok(read) => {
                let moved = self.read.as_ref().is_some_and(|was| was.updated != read.updated);
                if self.read.as_ref() != Some(read) {
                    self.prose = prose::Prose::new(read, self.all);
                }
                (self.read, self.failed) = (Some(read.clone()), None);
                // A confirmation asked of how it stood no longer stands once it stands otherwise.
                let open = read.state == Stands::Open;
                if matches!(self.asking, Some(Prompt::Merge { .. }) if !open || read.is_draft)
                    || matches!(self.asking, Some(Prompt::Close) if !open)
                {
                    self.asking = None;
                }
                self.settle_mark();
                moved && self.reads_changes
            }
            Err(why) => {
                self.unanswered(why, line);
                false
            }
        }
    }

    pub fn unanswered(&mut self, why: &str, line: &dyn Fn(&str) -> String) {
        self.failed = Some(format!("Cannot read it: {}", words::reason(why, line)));
    }

    /// A mark left on a review thread no longer shown goes.
    fn settle_mark(&mut self) {
        let threads = self.threads();
        if self.marked.as_ref().is_some_and(|marked| !threads.contains(marked)) {
            self.marked = None;
        }
    }

    /// Once its changes have first shown.
    pub fn reads_changes(&self) -> bool {
        self.reads_changes
    }

    /// Its changes are asked for, from their first page, the file chosen kept by its path.
    pub fn reading_changes(&mut self) {
        self.reads_changes = true;
        self.more = None;
        self.diff.read(true);
    }

    /// The page to ask for now, once the files read are scrolled near their end.
    pub fn wants_more(&self) -> Option<u32> {
        match self.more {
            Some((page, false)) if self.face == Face::Changes && self.diff.nears_last() => Some(page),
            _ => None,
        }
    }

    /// The page [`Self::wants_more`] named is asked for.
    pub fn reading_more(&mut self) {
        if let Some((_, asked)) = &mut self.more {
            *asked = true;
        }
    }

    /// Only the first answer to a read of the first page is taken, and after it only the answer to the page it left to
    /// ask for. `said` holds the page after the files it gives. Says whether it was taken. `clean` makes a path or a
    /// reason one line.
    pub fn changes_answered(
        &mut self,
        read: ChangesRead,
        said: Result<(&Diff, Option<u32>), &str>,
        clean: impl Fn(&str) -> String,
    ) -> bool {
        let after = said.ok().and_then(|(_, more)| more).map(|page| (page, false));
        let said = said.map(|(diff, _)| diff);
        match read {
            ChangesRead::First => {
                if !self.diff.answered(said, clean) {
                    return false;
                }
            }
            ChangesRead::More if matches!(self.more, Some((_, true))) => self.diff.more(said, clean),
            ChangesRead::More => return false,
        }
        self.more = after;
        true
    }

    /// What was asked of its changes last got no answer, whether their first page or the files after those read. A page
    /// that fails is not asked for again until the user says to.
    pub fn changes_unanswered(&mut self, why: &str, clean: impl Fn(&str) -> String) {
        if self.more.is_some() {
            self.more = None;
            self.diff.more(Err(why), clean);
        } else if self.reads_changes {
            self.diff.unanswered(&clean(why));
        }
    }

    /// What its bar says on the changes face, which shows them, rather than how the pull request stands.
    pub fn changes_status(&self) -> Option<String> {
        (self.face == Face::Changes).then(|| match (&self.more, &self.read) {
            (Some(_), Some(read)) => format!("{} of {} files", self.diff.files_read(), read.changed_files),
            _ => self.diff.status(),
        })
    }

    /// Whether it is time to read it again by itself, at `now`.
    pub fn due(&self, now: u64) -> bool {
        let every = match &self.read {
            Some(read) if read.state == Stands::Open => match checks_standing(&read.checks) {
                Some(standing) if !standing.running() => SETTLED_EVERY,
                _ => RUNNING_EVERY,
            },
            Some(_) => ENDED_EVERY,
            None => RUNNING_EVERY,
        };
        now.saturating_sub(self.asked_at) >= every
    }

    /// Whether it was read too long ago to be left as it is when the user comes back.
    pub fn stale(&self, now: u64) -> bool {
        now.saturating_sub(self.asked_at) >= AGAIN_AFTER
    }

    /// Whether the daemon's own reading of it says what the pane does not.
    fn differs(&self, snapshot: &PullRequestSnapshot) -> bool {
        self.read.as_ref().is_some_and(|read| {
            (read.state, read.is_draft, read.title.as_str()) != (snapshot.state, snapshot.is_draft, &snapshot.title)
                || snapshot.lines.is_some_and(|lines| (read.additions, read.deletions) != (lines.added, lines.removed))
        })
    }

    /// The daemon reads it apart from the pane, as it keeps linked pull requests current. Says whether to read it again:
    /// where a reading that moved says what the pane's own does not. A pull request both linked and found on the branch
    /// is read apart in each, so only the one that moved is compared. What the daemon reads while the pane's own read
    /// is in flight, `reading`, is weighed against that read's answer.
    pub fn weigh(&mut self, readings: &Readings, reading: bool) -> bool {
        if reading || *readings == self.weighed {
            return false;
        }
        let reads = readings.moved_from(&self.weighed).any(|moved| self.differs(moved));
        self.weighed = readings.clone();
        reads
    }

    /// As it opens, it weighs what the thread holds from then on.
    pub fn opened(&mut self, readings: Readings) {
        self.weighed = readings;
    }

    /// Its own keys, for the summary and what it asks: `watch` is whether the thread's agent watches it, where the thread
    /// can say, and `text` what the box being written in holds. The changes face's keys but those that turn it are the
    /// app's diff's, which it hands those `took` leaves.
    pub fn key(&mut self, press: &Press, watch: Option<bool>, text: &str) -> Pressed {
        if self.asking.is_some() {
            return self.asking_key(press, text);
        }
        if press.matches("escape") {
            // A mark shows only on the summary.
            let unmarked = self.face == Face::Summary && self.marked.take().is_some();
            return Pressed::took((!unmarked).then_some(Request::Close));
        }
        if press.matches("r") {
            return Pressed::took(Some(Request::Read));
        }
        if press.matches("c") {
            return Pressed::took(self.turn());
        }
        if self.face == Face::Changes {
            return Pressed::default();
        }
        let offered = self.offered(watch);
        let act = |act| Pressed::took(Some(Request::Act(act)));
        match () {
            () if press.matches("i") && !self.prose.images.is_empty() => return Pressed::took(Some(Request::Images)),
            () if press.matches("tab") || press.matches("shift+tab") => return self.mark_next(press.matches("tab")),
            () if press.matches("h") && offered.hidden.is_some() => {
                self.all = !self.all;
                if let Some(read) = &self.read {
                    self.prose = prose::Prose::new(read, self.all);
                }
                self.settle_mark();
            }
            () if press.matches("enter") && offered.write => return self.write(self.marked.clone()),
            () if press.matches("m") && offered.merge => {
                let Some((head, methods)) =
                    self.read.as_ref().and_then(|read| Some((read.head.clone()?, read.merge_methods.clone())))
                else {
                    return Pressed::took(None);
                };
                let last = LAST_METHOD.get().and_then(|last| methods.iter().position(|method| *method == last));
                self.asking = Some(Prompt::Merge { head, methods, at: last.unwrap_or(0), confirming: false });
            }
            () if press.matches("x") && offered.close == Some(true) => {
                self.asking = Some(Prompt::Close);
                return Pressed::took(Some(Request::Confirm));
            }
            () if press.matches("x") && offered.close == Some(false) => {
                return act(PullRequestAct::Open { open: true });
            }
            () if press.matches("d")
                && let Some(ready) = offered.ready =>
            {
                return act(PullRequestAct::Ready { ready });
            }
            () if press.matches("f") && offered.rerun => return act(PullRequestAct::Rerun),
            () if press.matches("w")
                && let Some(watching) = offered.watch =>
            {
                return act(PullRequestAct::Watch { watching });
            }
            () if press.matches("s")
                && let Some(resolved) = offered.resolve =>
            {
                let discussion = self.marked.clone().expect("a review thread is marked");
                return act(PullRequestAct::Resolve { discussion, resolved });
            }
            () => return Self::scroll_key(press),
        }
        Pressed::took(None)
    }

    fn asking_key(&mut self, press: &Press, text: &str) -> Pressed {
        let idle = self.acting.is_none();
        let Some(asking) = &mut self.asking else { return Pressed::default() };
        if matches!(asking, Prompt::Merge { confirming: true, .. } | Prompt::Close) {
            // The confirmation's to take.
            return Pressed::default();
        }
        if press.matches("escape") {
            let writing = matches!(asking, Prompt::Write(_));
            if let Prompt::Write(on) = asking {
                keep(self.id, on.clone(), text);
            }
            self.asking = None;
            return Pressed::took(writing.then_some(Request::StopWriting));
        }
        match asking {
            Prompt::Merge { methods, at, .. } if press.matches("up") || press.matches("down") => {
                let count = methods.len();
                *at = if press.matches("down") { (*at + 1) % count } else { (*at + count - 1) % count };
                LAST_METHOD.set(Some(methods[*at]));
                Pressed::took(None)
            }
            Prompt::Merge { confirming, .. } if press.matches("enter") && idle => {
                *confirming = true;
                Pressed::took(Some(Request::Confirm))
            }
            Prompt::Write(on) if press.matches("enter") => {
                if !idle || text.trim().is_empty() {
                    return Pressed::took(None);
                }
                let body = text.to_owned();
                // A box being written in stays until what it holds is posted, so that a failure loses none of it.
                let act = match on.clone() {
                    Some(discussion) => PullRequestAct::Reply { discussion, body },
                    None => PullRequestAct::Comment { body },
                };
                Pressed::took(Some(Request::Act(act)))
            }
            // The rest are the box's to take, but while it posts.
            Prompt::Write(_) => Pressed { took: !idle && !press.matches("ctrl+c"), ..Pressed::default() },
            _ => Pressed { took: !press.matches("ctrl+c"), ..Pressed::default() },
        }
    }

    /// The other face shows, as C or a click on how much it changes turns it, while it asks nothing. Asks for its changes
    /// where they show for the first time.
    pub fn turn(&mut self) -> Option<Request> {
        if self.asking.is_some() {
            return None;
        }
        self.face = match self.face {
            Face::Summary => Face::Changes,
            Face::Changes => Face::Summary,
        };
        (self.face == Face::Changes && !self.reads_changes).then_some(Request::Changes)
    }

    /// The confirmation it asks for now, of a merge chosen or a close.
    pub fn confirming(&self, line: &dyn Fn(&str) -> String) -> Option<Confirming> {
        let read = self.read.as_ref()?;
        let number = words::number(read);
        match self.asking.as_ref()? {
            Prompt::Merge { head, methods, at, confirming: true } => Some(Confirming {
                question: words::merge_question(read, line),
                says: words::method(methods[*at]).to_owned(),
                choices: ["Cancel", "Merge"],
                act: PullRequestAct::Merge { method: methods[*at], head: head.clone() },
            }),
            Prompt::Close => Some(Confirming {
                question: format!("Close #{number} without merging?"),
                says: String::new(),
                choices: ["Keep open", "Close"],
                act: PullRequestAct::Open { open: false },
            }),
            _ => None,
        }
    }

    /// The user answered the confirmation, going on with `act` or backing out with none. What it asks ends, and the
    /// act comes back to send, so long as nothing is being done and the pull request still stands as it did when asked.
    pub fn confirmed(&mut self, act: Option<PullRequestAct>) -> Option<PullRequestAct> {
        if matches!(self.asking, Some(Prompt::Merge { .. } | Prompt::Close)) {
            self.asking = None;
        }
        let read = self.read.as_ref()?;
        let open = read.state == Stands::Open;
        let stands = match act.as_ref()? {
            PullRequestAct::Merge { method, .. } => {
                LAST_METHOD.set(Some(*method));
                open && !read.is_draft
            }
            PullRequestAct::Open { open: false } => open,
            _ => true,
        };
        act.filter(|_| stands && self.acting.is_none())
    }

    /// The box to write in, on the review thread named or the pull request itself, holding what was put aside for it.
    fn write(&mut self, on: Option<String>) -> Pressed {
        let text = DRAFTS.with_borrow(|drafts| drafts.get(&(self.id, on.clone())).cloned()).unwrap_or_default();
        self.asking = Some(Prompt::Write(on));
        Pressed::took(Some(Request::Write(text)))
    }

    /// With none marked, the first going down and the last going up.
    fn mark_next(&mut self, down: bool) -> Pressed {
        let threads = self.threads();
        let count = threads.len();
        if count == 0 {
            return Pressed::took(None);
        }
        let at = self.marked.as_ref().and_then(|marked| threads.iter().position(|id| id == marked));
        let next = match (at, down) {
            (None, true) => 0,
            (None, false) => count - 1,
            (Some(at), true) => (at + 1) % count,
            (Some(at), false) => (at + count - 1) % count,
        };
        self.marked = Some(threads[next].clone());
        Pressed { took: true, reveal: self.marked.clone(), ..Pressed::default() }
    }

    /// A review thread clicked is marked, as Tab marks it.
    pub fn mark(&mut self, thread: String) {
        if self.asking.is_none() && self.threads().contains(&thread) {
            self.marked = Some(thread);
        }
    }

    fn scroll_key(press: &Press) -> Pressed {
        let scroll = match () {
            () if press.matches("pageup") => Scrolled::PageUp,
            () if press.matches("pagedown") || press.matches("space") => Scrolled::PageDown,
            () if press.matches("up") || press.matches("ctrl+up") => Scrolled::Up,
            () if press.matches("down") || press.matches("ctrl+down") => Scrolled::Down,
            () if press.matches("home") || press.matches("ctrl+home") => Scrolled::Top,
            () if press.matches("end") || press.matches("ctrl+end") => Scrolled::Bottom,
            () => return Pressed::default(),
        };
        Pressed { took: true, scroll: Some(scroll), ..Pressed::default() }
    }

    /// A way of merging clicked is chosen, which then asks to confirm, as Enter does. Says whether it asks.
    pub fn choose_method(&mut self, chosen: usize) -> bool {
        let idle = self.acting.is_none();
        match &mut self.asking {
            Some(Prompt::Merge { methods, at, confirming, .. }) if chosen < methods.len() && idle => {
                (*at, *confirming) = (chosen, true);
                LAST_METHOD.set(Some(methods[chosen]));
            }
            _ => return false,
        }
        true
    }

    /// What its keys may do now, each only where it applies.
    pub fn offered(&self, watch: Option<bool>) -> Offered {
        let idle = self.acting.is_none();
        let Some(read) = &self.read else { return Offered { write: idle, ..Offered::default() } };
        let open = read.state == Stands::Open;
        let marked = self
            .marked
            .as_ref()
            .and_then(|marked| read.discussions.iter().find(|discussion| discussion.id.as_ref() == Some(marked)));
        let hidden = read.discussions.iter().filter(|discussion| !kept(discussion)).count();
        let PullRequestAccess { writes, updates, authored } = read.access;
        Offered {
            write: idle,
            merge: idle && writes && open && !read.is_draft && read.head.is_some() && !read.merge_methods.is_empty(),
            ready: (idle && updates && open).then_some(read.is_draft),
            close: (idle && updates && read.state != Stands::Merged).then_some(open),
            rerun: idle && writes && open && read.checks.iter().any(|check| check.status.failed()),
            watch: watch.filter(|watching| idle && (*watching || open)).map(|watching| !watching),
            resolve: marked.filter(|_| idle && (writes || authored)).map(|discussion| !discussion.finished),
            hidden: (hidden > 0 || self.all).then_some(self.all),
        }
    }

    /// The act was sent, or with `sent` false could not be, as the daemon could not be reached.
    pub fn acting(&mut self, act: PullRequestAct, sent: bool, line: &dyn Fn(&str) -> String) {
        let (doing, _, not) = words::act(&act);
        self.said = Some(match sent {
            true => Said::new(format!("{doing}…"), Tone::Muted),
            false => Said::new(format!("{not}: {}", words::reason(UNREACHED, line)), Tone::Error),
        });
        self.acting = sent.then_some(act);
    }

    pub fn is_acting(&self) -> bool {
        self.acting.is_some()
    }

    /// The daemon answered the act sent. Returns whether what was written was posted, and so goes from the box; then
    /// the pull request is read again.
    pub fn acted(&mut self, said: Result<&PullRequestActOutcome, &str>, line: &dyn Fn(&str) -> String) -> bool {
        let Some(act) = self.acting.take() else { return false };
        let (_, done, not) = words::act(&act);
        self.said = Some(match said {
            Ok(PullRequestActOutcome::Merged { state: Stands::Open }) => {
                Said::new("GitHub took the merge, and has not merged it yet.", Tone::Success)
            }
            Ok(PullRequestActOutcome::Reran { checks }) => words::reran(checks, line),
            Ok(_) => Said::new(done, Tone::Success),
            Err(why) => Said::new(format!("{not}: {}", words::reason(why, line)), Tone::Error),
        });
        said.is_ok() && self.posted(&act)
    }

    /// What was written is gone from the box once it is posted.
    fn posted(&mut self, act: &PullRequestAct) -> bool {
        let on = match act {
            PullRequestAct::Comment { .. } => None,
            PullRequestAct::Reply { discussion, .. } => Some(discussion.clone()),
            _ => return false,
        };
        DRAFTS.with_borrow_mut(|drafts| drafts.remove(&(self.id, on.clone())));
        let writing = matches!(&self.asking, Some(Prompt::Write(writing)) if *writing == on);
        if writing {
            self.asking = None;
        }
        writing
    }

    /// The act was sent, and the link to the daemon dropped before it answered, so it may have been done.
    pub fn act_unanswered(&mut self, why: &str, line: &dyn Fn(&str) -> String) {
        if let Some(act) = self.acting.take() {
            let (doing, ..) = words::act(&act);
            self.said =
                Some(Said::new(format!("{doing} may not have finished: {}", words::reason(why, line)), Tone::Warning));
        }
    }

    /// The pane closes, and what it asks with it, but for a box being written in, whose words are put aside.
    pub fn released(&mut self, text: &str) {
        self.typed(text);
        self.asking.take_if(|asking| !matches!(asking, Prompt::Write(_)));
    }

    /// What the box being written in holds, put aside as it is typed, for an app whose pane keeps nothing once closed.
    pub fn typed(&self, text: &str) {
        if let Some(Prompt::Write(on)) = &self.asking {
            keep(self.id, on.clone(), text);
        }
    }

    /// The keys of the summary and of what it asks, the most useful first. `threads` says whether any review thread is
    /// drawn, and `scrolls` whether the summary runs past its room.
    pub fn hints(&self, watch: Option<bool>, scrolls: bool) -> Vec<Hint> {
        let label = |yes: bool, said: &'static str, otherwise: &'static str| if yes { said } else { otherwise };
        match &self.asking {
            Some(Prompt::Merge { confirming: true, .. } | Prompt::Close) => crate::confirm::KEYS.to_vec(),
            Some(Prompt::Merge { methods, .. }) => [
                Some(Hint::control("enter", "review")),
                (methods.len() > 1).then(|| Hint::own("↑↓", "method")),
                Some(Hint::control("esc", "cancel")),
            ]
            .into_iter()
            .flatten()
            .collect(),
            Some(Prompt::Write(on)) => vec![
                Hint::control("enter", if on.is_some() { "reply" } else { "comment" }),
                Hint::NEWLINE,
                Hint::control("esc", "cancel"),
            ],
            None => {
                let offered = self.offered(watch);
                let hints = [
                    Some(if self.marked.is_some() {
                        Hint::control("esc", "unmark")
                    } else {
                        Hint::own("esc", "close")
                    }),
                    offered.write.then(|| Hint::control("enter", label(self.marked.is_some(), "reply", "comment"))),
                    (!self.prose.images.is_empty()).then(|| Hint::control("i", "images")),
                    (!self.threads().is_empty()).then(|| Hint::own("tab", "review thread")),
                    offered.resolve.map(|resolve| Hint::control("s", label(resolve, "resolve", "unresolve"))),
                    offered.merge.then(|| Hint::control("m", "merge")),
                    offered.ready.map(|ready| Hint::control("d", label(ready, "ready", "draft"))),
                    offered.close.map(|close| Hint::control("x", label(close, "close", "reopen"))),
                    offered.rerun.then(|| Hint::control("f", "re-run failed")),
                    offered.watch.map(|watch| Hint::control("w", label(watch, "watch", "stop watching"))),
                    offered.hidden.map(|all| Hint::control("h", label(all, "hide finished", "show all"))),
                    Some(Hint::own("c", "changes")),
                    Some(Hint::control("r", "read again")),
                    scrolls.then(|| Hint::own("pgup pgdn", "scroll")),
                ];
                hints.into_iter().flatten().collect()
            }
        }
    }

    /// The keys of the changes face, `wide` where two sides fit and `scrolls` where the change runs past its room.
    pub fn changes_hints(&self, wide: bool, scrolls: bool) -> Vec<Hint> {
        let own = self.diff.hints(wide, scrolls);
        let hints = [
            Some(Hint::own("esc", "close")),
            Some(Hint::control("c", "summary")),
            own.file,
            own.way,
            own.scroll,
            Some(Hint::control("r", "read again")),
        ];
        hints.into_iter().flatten().collect()
    }

    /// The title of the box being written in: what it replies on, or that it comments.
    pub fn writing_title(&self, line: &dyn Fn(&str) -> String) -> Option<String> {
        let Some(Prompt::Write(on)) = &self.asking else { return None };
        let on = on.as_ref().and_then(|on| self.read.as_ref()?.discussions.iter().find(|d| d.id.as_ref() == Some(on)));
        Some(match on.map(|discussion| (discussion.path.as_deref(), discussion.line)) {
            Some((Some(path), Some(at))) => format!("Reply on {}:{at}", line(path)),
            Some((Some(path), None)) => format!("Reply on {}", line(path)),
            Some((None, _)) => "Reply".to_owned(),
            None => "Comment".to_owned(),
        })
    }

    /// What the box being written in shows while it holds nothing.
    pub fn placeholder(&self) -> &'static str {
        match &self.asking {
            Some(Prompt::Write(Some(_))) => "Reply",
            _ => "Comment",
        }
    }
}
