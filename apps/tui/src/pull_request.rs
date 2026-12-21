//! One of the thread's pull requests beside it, read through the user's own `gh` and read again as often as T3 Code
//! reads it. It has two faces, as T3 Code's pull request panel has its summary and its code tabs: the pull request
//! summarized, and its changes as GitHub gives them, drawn as the changes pane draws a thread's. On its summary the user
//! acts on it as T3 Code's panel offers, through the daemon's own steps for the agent's tools.

use crate::actions::Line as Row;
use crate::click::{Clicks, PointerAction, RowClick};
use crate::companions::{self, CompanionPane, PaneDrawFacts};
use crate::confirm::Confirm;
use crate::conversation::said_colors;
use crate::diff_view::DiffView;
use crate::feature::{Answer, Context, Feature, Keyed, Model};
use crate::fit::{columns, cut_end, one_line, shown_reason};
use crate::frame::Room;
use crate::keys::key_named;
use crate::keys_line::KeysLine;
use crate::list::standing_word;
use crate::theme::{self, Themed};
use crate::window::Window;
use lithium_client::commands::pull_request::PullRequestAt;
use lithium_client::daemons::Ticket;
use lithium_client::data::{
    Action, CheckStatus, ChecksStanding, Diff, Discussion, MergeMethod, PullRequestAccess, PullRequestAct,
    PullRequestActOutcome, PullRequestCheck, PullRequestDetail, PullRequestLink, PullRequestSnapshot,
    PullRequestStanding, PullRequestState, Remark, Reviewer, Thread, Verdict, checks_standing,
};
use lithium_client::keys::{Command, Hint, Reach};
use lithium_client::limits::duration;
use lithium_client::link::{DROPPED, UNREACHED};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::pull_request::{DiffPage, PullRequestResponse};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

/// As T3 Code reads an open pull request's checks again: sooner while any runs, or before any has shown.
const RUNNING_EVERY: u64 = 45;
const SETTLED_EVERY: u64 = 60;
/// As T3 Code reads the rest of a pull request again by itself, and all of one no longer open.
const ENDED_EVERY: u64 = 5 * 60;

/// As T3 Code, nothing is read by itself while the user has been away this long, and on return what was read longer
/// ago than [`AGAIN_AFTER`] is read again.
pub const IDLE_AFTER: u64 = 6 * 60;
const AGAIN_AFTER: u64 = 10;

const NO_DESCRIPTION: &str = "_No description provided._";

/// A pull request by what names it: its host, repository, and number, since two repositories may each have one of the
/// same number. It is passed as cheaply as the other panes' names, by a handle to the name, and saved as the name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PullRequestId(usize);

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Name {
    host: String,
    repository: String,
    number: u64,
}

thread_local! {
    /// Each name met, once, at its handle's place.
    static NAMES: RefCell<Vec<Name>> = const { RefCell::new(Vec::new()) };
    /// As T3 Code, the way of merging last chosen is chosen first again, wherever the repository allows it.
    static LAST_METHOD: Cell<Option<MergeMethod>> = const { Cell::new(None) };
}

/// The rows of a box being written in, as the Git actions' commit message has.
const WRITING_ROWS: u16 = 5;

/// Left of each discussion, where the marked review thread's bar goes.
const MARGIN: u16 = 2;

impl PullRequestId {
    pub fn of(link: &PullRequestLink) -> Self {
        Self::named(&link.host, &link.repository, link.number)
    }

    pub fn named(host: &str, repository: &str, number: u64) -> Self {
        Self::of_name(Name { host: host.to_owned(), repository: repository.to_owned(), number })
    }

    fn of_name(name: Name) -> Self {
        NAMES.with_borrow_mut(|names| match names.iter().position(|met| *met == name) {
            Some(at) => Self(at),
            None => {
                names.push(name);
                Self(names.len() - 1)
            }
        })
    }

    fn name<T>(self, read: impl FnOnce(&Name) -> T) -> T {
        NAMES.with_borrow(|names| read(&names[self.0]))
    }

    pub fn number(self) -> u64 {
        self.name(|name| name.number)
    }

    /// As the thread reaches it.
    fn at(self, thread: ThreadAt) -> PullRequestAt {
        self.name(|name| PullRequestAt {
            thread,
            host: name.host.clone(),
            repository: name.repository.clone(),
            number: name.number,
        })
    }

    pub fn names(self, link: &PullRequestLink) -> bool {
        self.name(|name| link.names(&name.host, &name.repository, name.number))
    }

    /// Of those the thread shows.
    pub fn in_thread(self, thread: &Thread) -> Option<&PullRequestLink> {
        thread.shown_pull_requests().iter().find(|link| self.names(link))
    }
}

impl Serialize for PullRequestId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.name(|name| name.serialize(serializer))
    }
}

impl<'de> Deserialize<'de> for PullRequestId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Name::deserialize(deserializer).map(Self::of_name)
    }
}

pub struct PullRequestPane {
    pub view: View,
    id: PullRequestId,
    bar: View,
    title: Text,
    status: Text,
    scroll: ScrollBox,
    column: View,
    changes: DiffView,
    /// What the user is asked to confirm, or writes, above the keys.
    ask: View,
    writing_box: View,
    writing: Textarea,
    /// How the last act went, or that it runs.
    said_text: Text,
    keys: Text,
    pub named: KeysLine,
    room: Room,
    face: Face,
    read: Option<PullRequestDetail>,
    asking: Option<PullRequestPrompt>,
    /// The act sent and not yet answered.
    acting: Option<(Ticket, PullRequestAct)>,
    said: Option<ActStatus>,
    /// The review thread marked, by its id, which a reply or a resolve acts on.
    marked: Option<String>,
    /// Whether the discussions T3 Code's filter leaves out show.
    all: bool,
    /// What was written and not yet posted, by the review thread it replies on, or none for a comment.
    drafts: HashMap<Option<String>, String>,
    /// The review threads drawn, in the order drawn.
    threads: Vec<(String, View)>,
    /// Clicks on how much it changes, on the review threads, and on the ways of merging.
    size: Window,
    discussions: Window<String>,
    choices: Window<usize>,
    /// Why the last read gave nothing, in words for the user.
    failed: Option<String>,
    asked: Option<Ticket>,
    /// In seconds since the Unix epoch.
    asked_at: u64,
    /// What the body was last built from, so that it is built again only when that changes.
    built: Option<BuildInputs>,
    /// Once its changes have first shown.
    reads_changes: bool,
    /// The latest request for its changes.
    changes_asked: Option<Ticket>,
    /// The page of its files after those read, with the request for it once it is asked for; none when all are read.
    more: Option<(u32, Option<Ticket>)>,
    /// Whether it is among the panes, rather than kept closed, when it reads nothing.
    among: bool,
    /// What it last drew of the thread shown.
    drawn: Held,
    /// The daemon's readings it last weighed against its own.
    weighed: Readings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Face {
    Summary,
    Changes,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PullRequestPaneRequest {
    /// The pull request, and its changes if they have been read.
    Read,
    /// Its changes, shown for the first time.
    Changes,
    Close,
    Act(PullRequestAct),
}

enum PullRequestPrompt {
    /// Pinned to the head shown when it was asked, as T3 Code pins a merge to the head its reader was shown.
    Merge { head: String, methods: Vec<MergeMethod>, at: usize, choice: Option<Confirm> },
    /// As T3 Code asks again before closing.
    Close(Confirm),
    /// On the review thread it names, or the pull request itself.
    Write(Option<String>),
}

struct ActStatus {
    words: String,
    how: ActProgress,
}

#[derive(Clone, Copy)]
enum ActProgress {
    Running,
    Done,
    Failed,
    Unknown,
}

/// What the thread shown holds of the pull request, which the pane draws besides its own reading.
#[derive(Default, PartialEq)]
struct Held {
    thread: Option<ThreadAt>,
    readings: Readings,
    watch: Option<bool>,
}

/// The daemon's own readings of the pull request, linked and found on the branch, which it reads apart.
#[derive(Clone, Default, PartialEq)]
struct Readings {
    linked: Option<PullRequestSnapshot>,
    found: Option<PullRequestSnapshot>,
}

impl Readings {
    /// Those that are not as they were in `was`.
    fn moved_from<'a>(&'a self, was: &'a Self) -> impl Iterator<Item = &'a PullRequestSnapshot> {
        let pairs = [(&self.linked, &was.linked), (&self.found, &was.found)];
        pairs.into_iter().filter_map(|(now, was)| now.as_ref().filter(|now| was.as_ref() != Some(*now)))
    }
}

#[derive(Clone, PartialEq)]
struct BuildInputs {
    read: Option<PullRequestDetail>,
    failed: Option<String>,
    all: bool,
    width: u16,
    theme: Theme,
    /// Its ages are counted from it, in minutes.
    minute: u64,
}

impl PullRequestPane {
    pub fn has_input(&self) -> bool {
        !self.drafts.is_empty()
            || matches!(self.asking, Some(PullRequestPrompt::Write(_))) && !self.writing.text().is_empty()
    }

    pub fn new(app: &App, id: PullRequestId, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let bar =
            View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).height(1).child(&title).child(&status);
        let column = View::new(app).column().gap(1).padding_x(1);
        let scroll = ScrollBox::new(app).grow(1.0).focusable(false);
        scroll.add(&column);
        let room = Room::new(0, 0);
        let changes = DiffView::new(app, &room, &named, clicks);
        changes.view.visible(false);
        let ask = View::new(app).column().padding_x(1).visible(false);
        let writing =
            Textarea::new(app).bind("shift+enter", EditorAction::Newline).bind("alt+enter", EditorAction::Newline);
        let writing_box = View::new(app)
            .border(BorderStyle::Rounded)
            .padding_x(1)
            .height(WRITING_ROWS)
            .child(&writing)
            .visible(false);
        let said_text = Text::new(app, "").wrap(WrapMode::Word).padding_x(1).visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        named.clicked_in(&keys);
        let view = View::new(app)
            .column()
            .child(&bar)
            .child(&scroll)
            .child(&changes.view)
            .child(&said_text)
            .child(&ask)
            .child(&writing_box)
            .child(&keys)
            .visible(false);
        let (read, failed, asked, built, changes_asked) = (None, None, None, None, None);
        let face = Face::Summary;
        Self {
            view,
            id,
            bar,
            title,
            status,
            scroll,
            column,
            changes,
            ask,
            writing_box,
            writing,
            said_text,
            keys,
            named,
            room,
            face,
            read,
            asking: None,
            acting: None,
            said: None,
            marked: None,
            all: false,
            drafts: HashMap::new(),
            threads: Vec::new(),
            size: Window::new(clicks),
            discussions: Window::new(clicks),
            choices: Window::new(clicks),
            failed,
            asked,
            asked_at: 0,
            built,
            changes_asked,
            reads_changes: false,
            more: None,
            among: false,
            drawn: Held::default(),
            weighed: Readings::default(),
        }
    }

    /// `None` for a read the daemon could not be sent.
    pub fn ask(&mut self, ticket: Option<Ticket>, now: u64) {
        (self.asked, self.asked_at) = (ticket, now);
    }

    /// Only the latest request's answer is taken, which then says whether to read the changes again: they have been
    /// read, and the pull request has changed since it was last read, as T3 Code reads its code tab again when the pull
    /// request's time of change moves. One that failed leaves an earlier read in place.
    pub fn answered(&mut self, app: &App, ticket: Ticket, said: Result<&PullRequestDetail, &str>) -> bool {
        if self.asked != Some(ticket) {
            return false;
        }
        self.asked = None;
        match said {
            Ok(read) => {
                let moved = self.read.as_ref().is_some_and(|was| was.updated != read.updated);
                (self.read, self.failed) = (Some(read.clone()), None);
                // A confirmation asked of how it stood no longer stands once it stands otherwise.
                let open = read.state == PullRequestState::Open;
                if matches!(self.asking, Some(PullRequestPrompt::Merge { .. }) if !open || read.is_draft)
                    || matches!(self.asking, Some(PullRequestPrompt::Close(_)) if !open)
                {
                    self.asking = None;
                }
                moved && self.reads_changes()
            }
            Err(why) => {
                self.failed = Some(format!("Cannot read it: {}", shown_reason(app, why)));
                false
            }
        }
    }

    /// Once its changes have first shown.
    pub fn reads_changes(&self) -> bool {
        self.reads_changes
    }

    /// The file chosen stays chosen by its path if the answer still has it. `None` for a read the daemon could not be
    /// sent.
    pub fn ask_changes(&mut self, ticket: Option<Ticket>) {
        (self.reads_changes, self.changes_asked, self.more) = (true, ticket, None);
        self.changes.read(true);
    }

    /// The page to ask for now, as T3 Code reads the files that follow once those read are scrolled near their end.
    pub fn wants_more(&self) -> Option<u32> {
        match self.more {
            Some((page, None)) if self.face == Face::Changes && self.changes.nears_last() => Some(page),
            _ => None,
        }
    }

    pub fn ask_more(&mut self, ticket: Ticket) {
        if let Some((_, asked)) = &mut self.more {
            *asked = Some(ticket);
        }
    }

    /// Only the latest request's first answer is taken, and after it only the answer to the page it left to ask for.
    /// `said` holds the page after the files it gives. A page that fails is not asked for again, as T3 Code asks again
    /// only when told to.
    pub fn changes_answered(&mut self, app: &App, ticket: Ticket, said: Result<(&Diff, Option<u32>), &str>) -> bool {
        let after = said.ok().and_then(|(_, more)| more).map(|page| (page, None));
        let said = said.map(|(diff, _)| diff);
        if self.changes_asked == Some(ticket) && self.changes.answered(app, said) {
            self.more = after;
            return true;
        }
        if !matches!(self.more, Some((_, Some(asked))) if asked == ticket) {
            return false;
        }
        self.more = after;
        self.changes.more(app, said);
        true
    }

    /// Those asked for last got no answer, whether the first of its changes or the files after those read.
    pub fn changes_unanswered(&mut self, app: &App, why: &str) {
        if matches!(self.more, Some((_, Some(_)))) {
            self.more_unanswered(app, why);
        } else if self.reads_changes() {
            self.changes.unanswered(app, why);
        }
    }

    fn more_unanswered(&mut self, app: &App, why: &str) {
        self.more = None;
        self.changes.more(app, Err(why));
    }

    pub fn unanswered(&mut self, app: &App, why: &str) {
        self.asked = None;
        self.failed = Some(format!("Cannot read it: {}", shown_reason(app, why)));
    }

    /// Whether it is time to read it again by itself.
    pub fn due(&self, now: u64) -> bool {
        let every = match &self.read {
            Some(read) if read.state == PullRequestState::Open => match checks_standing(&read.checks) {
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
    pub fn differs(&self, snapshot: &PullRequestSnapshot) -> bool {
        self.read.as_ref().is_some_and(|read| {
            (read.state, read.is_draft, read.title.as_str()) != (snapshot.state, snapshot.is_draft, &snapshot.title)
                || snapshot.lines.is_some_and(|lines| (read.additions, read.deletions) != (lines.added, lines.removed))
        })
    }

    pub fn standing(&self) -> Option<PullRequestStanding> {
        self.read.as_ref().map(PullRequestDetail::standing)
    }

    pub fn title(&self) -> Option<&str> {
        self.read.as_ref().map(|read| read.title.as_str())
    }

    /// Its own keys: the rest, the screen's, but for those a box being written in takes, which the `bool` says are
    /// not taken. `watch` is whether the thread's agent watches it, where the thread can say; `None` where it cannot.
    pub fn key(&mut self, app: &App, key: &KeyEvent, watch: Option<bool>) -> (bool, Option<PullRequestPaneRequest>) {
        if self.asking.is_some() {
            return self.asking_key(app, key);
        }
        if key.matches("escape") {
            // A mark shows only on the summary.
            let unmarked = self.face == Face::Summary && self.marked.take().is_some();
            return (true, (!unmarked).then_some(PullRequestPaneRequest::Close));
        }
        if key.matches("r") {
            return (true, Some(PullRequestPaneRequest::Read));
        }
        if key.matches("c") {
            self.face = match self.face {
                Face::Summary => Face::Changes,
                Face::Changes => Face::Summary,
            };
            return (
                true,
                (self.face == Face::Changes && !self.reads_changes()).then_some(PullRequestPaneRequest::Changes),
            );
        }
        if self.face == Face::Changes {
            return (self.changes.key(app, key), None);
        }
        let offered = self.offered(watch);
        let read = self.read.as_ref();
        let act = |act| (true, Some(PullRequestPaneRequest::Act(act)));
        match () {
            () if key.matches("tab") || key.matches("shift+tab") => self.mark_next(key.matches("tab")),
            () if key.matches("h") && offered.hidden.is_some() => self.all = !self.all,
            () if key.matches("enter") && offered.write => self.write(app, self.marked.clone()),
            () if key.matches("m") && offered.merge => {
                let Some((head, methods)) =
                    read.and_then(|read| Some((read.head.clone()?, read.merge_methods.clone())))
                else {
                    return (true, None);
                };
                let last = LAST_METHOD.get().and_then(|last| methods.iter().position(|method| *method == last));
                self.asking = Some(PullRequestPrompt::Merge { head, methods, at: last.unwrap_or(0), choice: None });
            }
            () if key.matches("x") && offered.close == Some(true) => {
                self.asking = Some(PullRequestPrompt::Close(Confirm::new("Keep open", "Close")))
            }
            () if key.matches("x") && offered.close == Some(false) => return act(PullRequestAct::Open { open: true }),
            () if key.matches("d")
                && let Some(ready) = offered.ready =>
            {
                return act(PullRequestAct::Ready { ready });
            }
            () if key.matches("f") && offered.rerun => return act(PullRequestAct::Rerun),
            () if key.matches("w")
                && let Some(watching) = offered.watch =>
            {
                return act(PullRequestAct::Watch { watching });
            }
            () if key.matches("s")
                && let Some(resolved) = offered.resolve =>
            {
                let discussion = self.marked.clone().expect("a review thread is marked");
                return act(PullRequestAct::Resolve { discussion, resolved });
            }
            () => return (self.scroll_key(key), None),
        }
        (true, None)
    }

    fn asking_key(&mut self, app: &App, key: &KeyEvent) -> (bool, Option<PullRequestPaneRequest>) {
        let idle = self.acting.is_none();
        let Some(asking) = &mut self.asking else { return (false, None) };
        if key.matches("escape") {
            if let PullRequestPrompt::Write(on) = asking {
                let text = self.writing.text();
                match text.trim().is_empty() {
                    true => drop(self.drafts.remove(on)),
                    false => drop(self.drafts.insert(on.clone(), text)),
                }
                app.blur();
            }
            self.asking = None;
            return (true, None);
        }
        let act = match asking {
            PullRequestPrompt::Merge { methods, at, choice: None, .. } if key.matches("up") || key.matches("down") => {
                let count = methods.len();
                *at = if key.matches("down") { (*at + 1) % count } else { (*at + count - 1) % count };
                LAST_METHOD.set(Some(methods[*at]));
                return (true, None);
            }
            PullRequestPrompt::Merge { choice: choice @ None, .. } if key.matches("enter") && idle => {
                *choice = Some(Confirm::new("Cancel", "Merge"));
                return (true, None);
            }
            PullRequestPrompt::Merge { head, methods, at, choice: Some(choice) } if idle => match choice.key(key) {
                Some(1) => {
                    LAST_METHOD.set(Some(methods[*at]));
                    PullRequestAct::Merge { method: methods[*at], head: head.clone() }
                }
                Some(_) => {
                    self.asking = None;
                    return (true, None);
                }
                None => return (true, None),
            },
            PullRequestPrompt::Close(choice) if idle => match choice.key(key) {
                Some(1) => PullRequestAct::Open { open: false },
                Some(_) => {
                    self.asking = None;
                    return (true, None);
                }
                None => return (true, None),
            },
            PullRequestPrompt::Write(on) if key.matches("enter") => {
                let body = self.writing.text();
                if !idle || body.trim().is_empty() {
                    return (true, None);
                }
                // As T3 Code locks its box while posting, since a post clears it.
                app.blur();
                match on.clone() {
                    Some(discussion) => PullRequestAct::Reply { discussion, body },
                    None => PullRequestAct::Comment { body },
                }
            }
            // The rest are the box's to take, but while it posts.
            PullRequestPrompt::Write(_) => return (!idle && !key.matches("ctrl+c"), None),
            _ => return (!key.matches("ctrl+c"), None),
        };
        // A box being written in stays until what it holds is posted, so that a failure loses none of it.
        if !matches!(act, PullRequestAct::Comment { .. } | PullRequestAct::Reply { .. }) {
            self.asking = None;
        }
        (true, Some(PullRequestPaneRequest::Act(act)))
    }

    fn write(&mut self, app: &App, on: Option<String>) {
        self.writing.set_text(self.drafts.get(&on).map_or("", String::as_str));
        self.writing.placeholder(if on.is_some() { "Reply" } else { "Comment" });
        self.asking = Some(PullRequestPrompt::Write(on));
        // A widget hidden takes no keyboard.
        self.writing_box.visible(true);
        self.focus(app);
    }

    /// Gives the box being written in the keyboard, where there is one and it is not posting.
    pub fn focus(&self, app: &App) {
        if matches!(self.asking, Some(PullRequestPrompt::Write(_))) && self.acting.is_none() {
            app.blur();
            self.writing.focus();
        }
    }

    /// With none marked, the first going down and the last going up.
    fn mark_next(&mut self, down: bool) {
        let count = self.threads.len();
        if count == 0 {
            return;
        }
        let at = self.marked.as_ref().and_then(|marked| self.threads.iter().position(|(id, _)| id == marked));
        let next = match (at, down) {
            (None, true) => 0,
            (None, false) => count - 1,
            (Some(at), true) => (at + 1) % count,
            (Some(at), false) => (at + count - 1) % count,
        };
        let (id, view) = &self.threads[next];
        self.marked = Some(id.clone());
        self.scroll.scroll_into_view(view);
    }

    /// What its keys may do now, as T3 Code offers each only where it applies.
    fn offered(&self, watch: Option<bool>) -> OfferedActs {
        let idle = self.acting.is_none();
        let Some(read) = &self.read else { return OfferedActs { write: idle, ..OfferedActs::default() } };
        let open = read.state == PullRequestState::Open;
        let marked = self
            .marked
            .as_ref()
            .and_then(|marked| read.discussions.iter().find(|discussion| discussion.id.as_ref() == Some(marked)));
        let hidden = read.discussions.iter().filter(|discussion| !kept(discussion)).count();
        let PullRequestAccess { writes, updates, authored } = read.access;
        OfferedActs {
            write: idle,
            merge: idle && writes && open && !read.is_draft && read.head.is_some() && !read.merge_methods.is_empty(),
            ready: (idle && updates && open).then_some(read.is_draft),
            close: (idle && updates && read.state != PullRequestState::Merged).then_some(open),
            rerun: idle && writes && open && read.checks.iter().any(|check| check.status.failed()),
            watch: watch.filter(|watching| idle && (*watching || open)).map(|watching| !watching),
            resolve: marked.filter(|_| idle && (writes || authored)).map(|discussion| !discussion.finished),
            hidden: (hidden > 0 || self.all).then_some(self.all),
        }
    }

    /// Only this act's answer is taken; then the pull request is read again, as T3 Code reads it after an action.
    /// `None` for an act the daemon could not be sent.
    pub fn acting(&mut self, app: &App, ticket: Option<Ticket>, act: PullRequestAct) {
        let (doing, _, not) = words(&act);
        self.said = Some(match ticket {
            Some(_) => ActStatus { words: format!("{doing}…"), how: ActProgress::Running },
            None => ActStatus { words: format!("{not}: {}", shown_reason(app, UNREACHED)), how: ActProgress::Failed },
        });
        self.acting = ticket.map(|ticket| (ticket, act));
    }

    /// Whether it was this pane's act that answered.
    pub fn acted(&mut self, app: &App, ticket: Ticket, said: Result<&PullRequestActOutcome, &str>) -> bool {
        let Some((_, act)) = self.acting.take_if(|(acting, _)| *acting == ticket) else { return false };
        let (_, done, not) = words(&act);
        self.said = Some(match said {
            Ok(PullRequestActOutcome::Merged { state: PullRequestState::Open }) => ActStatus {
                words: "GitHub took the merge, and has not merged it yet.".to_owned(),
                how: ActProgress::Done,
            },
            Ok(PullRequestActOutcome::Reran { checks }) => reran(app, checks),
            Ok(_) => ActStatus { words: done.to_owned(), how: ActProgress::Done },
            Err(why) => ActStatus { words: format!("{not}: {}", shown_reason(app, why)), how: ActProgress::Failed },
        });
        if said.is_ok() {
            self.posted(&act);
        }
        true
    }

    /// What was written is gone from the box once it is posted.
    fn posted(&mut self, act: &PullRequestAct) {
        let on = match act {
            PullRequestAct::Comment { .. } => None,
            PullRequestAct::Reply { discussion, .. } => Some(discussion.clone()),
            _ => return,
        };
        self.drafts.remove(&on);
        if matches!(&self.asking, Some(PullRequestPrompt::Write(writing)) if *writing == on) {
            self.asking = None;
            self.writing.set_text("");
        }
    }

    /// The act was sent, and the link to the daemon dropped before it answered, so it may have been done.
    fn act_unanswered(&mut self, app: &App, why: &str) {
        if let Some((_, act)) = self.acting.take() {
            let (doing, ..) = words(&act);
            let words = format!("{doing} may not have finished: {}", shown_reason(app, why));
            self.said = Some(ActStatus { words, how: ActProgress::Unknown });
        }
    }

    /// How much it changes clicked shows the changes, as C does; a review thread clicked is marked; a way of merging
    /// clicked is chosen, as Enter chooses it.
    pub fn point(&mut self, row: RowClick) -> Option<PointerAction> {
        if let Some(PullRequestPrompt::Merge { at, choice, .. }) = &mut self.asking
            && let Some(chosen) = self.choices.pointed(row)
        {
            *at = chosen;
            *choice = None;
            return Some(PointerAction::enter());
        }
        match self.face {
            // The key is the pane's only while it asks nothing: a box being written in would take it as text.
            Face::Summary if self.size.pointed(row).is_some() => {
                key_named("c").filter(|_| self.asking.is_none()).map(PointerAction::Press)
            }
            Face::Summary => {
                self.marked = Some(self.discussions.pointed(row)?);
                Some(PointerAction::Marked)
            }
            Face::Changes => self.changes.point(row),
        }
    }

    fn scroll_key(&self, key: &KeyEvent) -> bool {
        let rows = f64::from(self.scroll.rect().height.max(1.0));
        let page = (rows - 2.0).max(1.0);
        match () {
            () if key.matches("pageup") => drop(self.scroll.scroll_by(0.0, -page)),
            () if key.matches("pagedown") || key.matches("space") => drop(self.scroll.scroll_by(0.0, page)),
            () if key.matches("up") || key.matches("ctrl+up") => drop(self.scroll.scroll_by(0.0, -1.0)),
            () if key.matches("down") || key.matches("ctrl+down") => drop(self.scroll.scroll_by(0.0, 1.0)),
            () if key.matches("home") || key.matches("ctrl+home") => drop(self.scroll.scroll_to(0.0, 0.0)),
            () if key.matches("end") || key.matches("ctrl+end") => drop(self.scroll.scroll_to_bottom()),
            () => return false,
        }
        true
    }

    fn scrolls(&self) -> bool {
        self.scroll.content_view().rect().height > self.scroll.rect().height
    }

    /// What its bar says on the changes face, which shows them, rather than how the pull request stands.
    pub fn changes_status(&self) -> Option<String> {
        (self.face == Face::Changes).then(|| match (&self.more, &self.read) {
            (Some(_), Some(read)) => format!("{} of {} files", self.changes.files_read(), read.changed_files),
            _ => self.changes.status(),
        })
    }

    pub fn draw(&mut self, app: &App, around: PullRequestSurroundings) {
        let PullRequestSurroundings { title, status, lit, others: [threads, next], now, watch, lines } = around;
        let theme = app.theme();
        let (fill, words) = if lit { (theme.highlight_bg, theme.highlight_fg) } else { (theme.surface, theme.muted) };
        let (width, _) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        self.bar.bg(fill);
        let status = cut_end(app, status, inside);
        let room = inside.saturating_sub(columns(app, &status) + usize::from(!status.is_empty()));
        self.title.fg(words).set_text(cut_end(app, title, room));
        self.status.fg(words).set_text(status);
        self.scroll.visible(self.face == Face::Summary);
        self.changes.view.visible(self.face == Face::Changes);
        self.draw_asking(app, inside);
        self.draw_said(app);
        if self.face == Face::Summary {
            self.draw_body(app, theme, width, now, lines);
        }
        let keys = match (self.face, &self.asking) {
            (_, Some(PullRequestPrompt::Merge { choice: Some(choice), methods, .. })) => choice.draw_apart(
                app,
                &self.named,
                usize::from(width),
                usize::from(self.room.height()).saturating_sub(3 + methods.len()),
            ),
            (_, Some(PullRequestPrompt::Close(choice))) => choice.draw_apart(
                app,
                &self.named,
                usize::from(width),
                usize::from(self.room.height()).saturating_sub(3),
            ),
            (_, Some(PullRequestPrompt::Merge { methods, .. })) => {
                let hints = [
                    Some(Hint::own("enter", "review")),
                    (methods.len() > 1).then(|| Hint::own("↑↓", "method")),
                    Some(Hint::own("esc", "cancel")),
                ];
                self.named.row(app, hints.into_iter().flatten().collect(), usize::from(width))
            }
            (_, Some(PullRequestPrompt::Write(on))) => self.named.row(
                app,
                vec![
                    Hint::own("enter", if on.is_some() { "reply" } else { "comment" }),
                    Hint::own("shift+enter", "new line"),
                    Hint::own("esc", "cancel"),
                ],
                usize::from(width),
            ),
            (Face::Summary, None) => {
                let offered = self.offered(watch);
                let label = |yes: bool, said: &'static str, otherwise: &'static str| if yes { said } else { otherwise };
                let hints = [
                    Some(Hint::own("esc", if self.marked.is_some() { "unmark" } else { "close" })),
                    offered.write.then(|| Hint::own("enter", label(self.marked.is_some(), "reply", "comment"))),
                    (!self.threads.is_empty()).then(|| Hint::own("tab", "review thread")),
                    offered.resolve.map(|resolve| Hint::own("s", label(resolve, "resolve", "unresolve"))),
                    offered.merge.then(|| Hint::own("m", "merge")),
                    offered.ready.map(|ready| Hint::own("d", label(ready, "ready", "draft"))),
                    offered.close.map(|close| Hint::own("x", label(close, "close", "reopen"))),
                    offered.rerun.then(|| Hint::own("f", "re-run failed")),
                    offered.watch.map(|watch| Hint::own("w", label(watch, "watch", "stop watching"))),
                    offered.hidden.map(|all| Hint::own("h", label(all, "hide finished", "show all"))),
                    Some(Hint::own("c", "changes")),
                    Some(Hint::own("r", "read again")),
                    self.scrolls().then(|| Hint::own("pgup pgdn", "scroll")),
                    threads,
                    next,
                ];
                self.named.row(app, hints.into_iter().flatten().collect(), usize::from(width))
            }
            (Face::Changes, None) => self.changes.keys_line(app, |own| {
                let hints = [
                    Some(Hint::own("esc", "close")),
                    Some(Hint::own("c", "summary")),
                    own.file,
                    own.way,
                    own.scroll,
                    Some(Hint::own("r", "read again")),
                    threads.clone(),
                    next.clone(),
                ];
                hints.into_iter().flatten().collect()
            }),
        };
        self.keys.fg(theme.muted).set_text(keys);
        self.keys.height(u16::try_from(self.named.rows()).unwrap_or(u16::MAX));
        if self.face == Face::Changes {
            self.changes.draw(app);
        }
    }

    /// The review threads it builds, and the mark left on one still there, are what the keys line then offers.
    fn draw_body(&mut self, app: &App, theme: Theme, width: u16, now: u64, lines: Option<(u64, u64)>) {
        theme::scrollbars(&self.scroll, &theme);
        // Draw the same totals as thread details while the rest of a new reading is still on its way.
        let mut read = self.read.clone();
        if let (Some(read), Some((added, removed))) = (&mut read, lines) {
            (read.additions, read.deletions) = (added, removed);
        }
        let built = BuildInputs { read, failed: self.failed.clone(), all: self.all, width, theme, minute: now / 60 };
        if self.built.as_ref() != Some(&built) {
            let inside = usize::from(width).saturating_sub(3);
            let pen = Pen { app, theme: &theme, inside, now, size: &self.size };
            self.column.clear();
            self.threads.clear();
            self.size.afresh();
            for widget in pen.body(&built, &mut self.threads) {
                self.column.add(&widget);
            }
            self.discussions.afresh();
            for (id, view) in &self.threads {
                self.discussions.row(view, id.clone());
            }
            self.built = Some(built);
        }
        if self.marked.as_ref().is_some_and(|marked| !self.threads.iter().any(|(id, _)| id == marked)) {
            self.marked = None;
        }
        // The bar takes the place of a column of the margin, so that marking moves nothing.
        for (id, view) in &self.threads {
            match self.marked.as_ref() == Some(id) {
                true => view.border_sides(Sides::LEFT).border_color(theme.accent).padding_edge(Edge::Left, MARGIN - 1),
                false => view.border_sides(Sides::NONE).padding_edge(Edge::Left, MARGIN),
            };
        }
    }

    fn draw_asking(&mut self, app: &App, inside: usize) {
        let theme = app.theme();
        let writing = match &self.asking {
            Some(PullRequestPrompt::Write(on)) => Some(on),
            _ => None,
        };
        self.writing_box.visible(writing.is_some()).border_color(theme.border);
        self.writing.in_theme(&theme);
        if let Some(on) = writing {
            let on =
                on.as_ref().and_then(|on| self.read.as_ref()?.discussions.iter().find(|d| d.id.as_ref() == Some(on)));
            let title = match on.map(|discussion| (discussion.path.as_deref(), discussion.line)) {
                Some((Some(path), Some(line))) => format!("Reply on {}:{line}", one_line(app, path)),
                Some((Some(path), None)) => format!("Reply on {}", one_line(app, path)),
                Some((None, _)) => "Reply".to_owned(),
                None => "Comment".to_owned(),
            };
            self.writing_box.title(cut_end(app, &title, inside.saturating_sub(2)));
        }
        self.ask.clear();
        self.choices.afresh();
        let number = self.read.as_ref().map(|read| read.url.rsplit('/').next().unwrap_or_default().to_owned());
        let rows = match &self.asking {
            Some(PullRequestPrompt::Merge { methods, at, .. }) => {
                let base = self.read.as_ref().map(|read| one_line(app, &read.base_branch)).unwrap_or_default();
                let question = format!("Merge #{} into {base}?", number.unwrap_or_default());
                let mut rows = vec![Row::text(cut_end(app, &question, inside), theme.warning)];
                for (index, method) in methods.iter().enumerate() {
                    let mark = if index == *at { "›" } else { " " };
                    let row = Row::text(format!("{mark} {}", method_words(*method)), theme.foreground);
                    rows.push(row.marked(index).chosen(index == *at));
                }
                rows
            }
            Some(PullRequestPrompt::Close(_)) => {
                let question = format!("Close #{} without merging?", number.unwrap_or_default());
                vec![Row::text(cut_end(app, &question, inside), theme.warning)]
            }
            Some(PullRequestPrompt::Write(_)) | None => Vec::new(),
        };
        self.ask.visible(!rows.is_empty());
        for row in rows {
            self.ask.add(&row.show(app, &self.choices));
        }
    }

    fn draw_said(&self, app: &App) {
        let theme = app.theme();
        self.said_text.visible(self.said.is_some());
        let Some(said) = &self.said else { return };
        let color = match said.how {
            ActProgress::Running => theme.muted,
            ActProgress::Done => theme.success,
            ActProgress::Failed => theme.error,
            ActProgress::Unknown => theme.warning,
        };
        self.said_text.fg(color).set_text(said.words.as_str());
    }
}

/// What the pane draws with, of what is around it.
pub struct PullRequestSurroundings<'a> {
    pub lines: Option<(u64, u64)>,
    pub title: &'a str,
    pub status: &'a str,
    pub lit: bool,
    /// The screen's keys for the projects and the next pane.
    pub others: [Option<Hint>; 2],
    /// In seconds since the Unix epoch.
    pub now: u64,
    /// As [`PullRequestPane::key`] takes it.
    pub watch: Option<bool>,
}

#[derive(Default)]
struct OfferedActs {
    write: bool,
    merge: bool,
    /// Whether it would be marked ready, or made a draft again.
    ready: Option<bool>,
    /// Whether it would be closed, or opened again.
    close: Option<bool>,
    rerun: bool,
    /// Whether the agent's watch would begin, or end.
    watch: Option<bool>,
    /// Whether the marked review thread would be resolved, or opened again.
    resolve: Option<bool>,
    /// Whether what T3 Code's filter leaves out shows now.
    hidden: Option<bool>,
}

/// As T3 Code names them.
fn method_words(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Merge => "Merge",
        MergeMethod::Squash => "Squash and merge",
        MergeMethod::Rebase => "Rebase and merge",
    }
}

/// What it is doing, what it did, and what it did not do.
fn words(act: &PullRequestAct) -> (&'static str, &'static str, &'static str) {
    match act {
        PullRequestAct::Merge { .. } => ("Merging", "Merged.", "Not merged"),
        PullRequestAct::Comment { .. } => ("Posting the comment", "Comment posted.", "Comment not posted"),
        PullRequestAct::Reply { .. } => ("Posting the reply", "Reply posted.", "Reply not posted"),
        PullRequestAct::Resolve { resolved: true, .. } => ("Resolving", "Resolved.", "Not resolved"),
        PullRequestAct::Resolve { resolved: false, .. } => ("Unresolving", "Unresolved.", "Not unresolved"),
        PullRequestAct::Ready { ready: true } => {
            ("Marking it ready for review", "Marked ready for review.", "Not marked ready")
        }
        PullRequestAct::Ready { ready: false } => {
            ("Converting it to a draft", "Converted to a draft.", "Not converted to a draft")
        }
        PullRequestAct::Open { open: false } => ("Closing it", "Closed.", "Not closed"),
        PullRequestAct::Open { open: true } => ("Reopening it", "Reopened.", "Not reopened"),
        PullRequestAct::Rerun => ("Re-running the failed checks", "Re-running the failed checks.", "Not re-run"),
        PullRequestAct::Watch { watching: true } => {
            ("Starting the agent's watch", "The agent now watches it.", "Not watched")
        }
        PullRequestAct::Watch { watching: false } => {
            ("Stopping the agent's watch", "The agent no longer watches it.", "Still watched")
        }
    }
}

/// GitHub re-runs some checks and refuses others, so each refusal is said.
fn reran(app: &App, checks: &[lithium_client::data::CheckRerun]) -> ActStatus {
    let refused: Vec<_> = checks.iter().filter_map(|check| Some((&check.name, check.refused.as_ref()?))).collect();
    let ran = checks.len() - refused.len();
    let running = format!("Re-running {ran} failed {}", plural(ran, "check"));
    let Some((name, why)) = refused.first() else {
        let words = if ran == 0 { "No check had failed.".to_owned() } else { format!("{running}.") };
        return ActStatus { words, how: ActProgress::Done };
    };
    let refusal = format!("{} was not: {}", one_line(app, name), shown_reason(app, why));
    let others = match refused.len() - 1 {
        0 => String::new(),
        more => format!(" ({more} more not)"),
    };
    match ran {
        0 => ActStatus { words: format!("Not re-run: {refusal}{others}"), how: ActProgress::Failed },
        _ => ActStatus { words: format!("{running}; {refusal}{others}"), how: ActProgress::Unknown },
    }
}

struct Pen<'a> {
    app: &'a App,
    theme: &'a Theme,
    /// Columns the body has inside its margins.
    inside: usize,
    now: u64,
    /// Takes the clicks on how much it changes.
    size: &'a Window,
}

type Line = Vec<Span<'static>>;

pub(crate) fn line_counts(added: u64, removed: u64, theme: &Theme) -> [Span<'static>; 3] {
    let (colors, (added, removed)) = (theme::diff(theme), lithium_client::details::lines(added, removed));
    [added.fg(colors.added_sign), " ".into(), removed.fg(colors.removed_sign)]
}

impl Pen<'_> {
    /// Each review thread drawn goes into `threads`, in the order drawn.
    fn body(&self, built: &BuildInputs, threads: &mut Vec<(String, View)>) -> Vec<View> {
        let failed =
            built.failed.as_deref().map(|failed| self.lines(vec![vec![failed.to_owned().fg(self.theme.error)]]));
        let Some(read) = &built.read else {
            let reading = vec![vec!["Reading the pull request…".fg(self.theme.muted)]];
            return vec![failed.unwrap_or_else(|| self.lines(reading))];
        };
        let mut body: Vec<View> = failed.into_iter().collect();
        body.push(self.head(read));
        body.push(self.lines(self.facts(read)));
        body.push(self.section("Description", None, vec![self.markdown(&read.body, NO_DESCRIPTION)]));
        body.push(self.section("Checks", None, vec![self.lines(self.checks(&read.checks))]));
        body.push(self.comments(read, built.all, threads));
        body
    }

    /// Its standing, who opened it, when it last changed, where it merges, and how much it changes. A click on that
    /// last shows the changes, which T3 Code's panel has a tab to click for.
    fn head(&self, read: &PullRequestDetail) -> View {
        let theme = self.theme;
        let (word, color) = standing_word(read.standing(), theme);
        let mut first: Line = vec![capitalized(word).fg(color).bold()];
        if let Some(author) = &read.author {
            first.extend([" · ".fg(theme.muted), one_line(self.app, author).fg(theme.foreground)]);
        }
        if let Some(updated) = read.updated {
            first.push(format!(" · updated {}", self.ago(updated)).fg(theme.muted));
        }
        let branches = format!("{} ← {}", one_line(self.app, &read.base_branch), one_line(self.app, &read.head_branch));
        let files = if read.changed_files == 1 { "1 file".to_owned() } else { format!("{} files", read.changed_files) };
        let mut size = vec![format!("{files}  ").fg(theme.muted)];
        size.extend(line_counts(read.additions, read.deletions, theme));
        let said = self.lines(vec![first, vec![cut_end(self.app, &branches, self.inside).fg(theme.muted)]]);
        let size = Text::new(self.app, "").wrap(WrapMode::Word).set_text(size);
        self.size.row(&size, ());
        // In a row it is only as wide as what it says, so that a click on the empty cells beside it is not one on it.
        let sized = View::new(self.app).row().child(&size);
        View::new(self.app).column().child(&said).child(&sized)
    }

    /// The checks as one, the reviewers, and the labels, as T3 Code's summary lists them under its head.
    fn facts(&self, read: &PullRequestDetail) -> Vec<Line> {
        let theme = self.theme;
        let (checks, color) = checks_said(&read.checks, theme);
        let mut facts = vec![self.fact("Checks", vec![checks.fg(color)])];
        let reviewers: Vec<Span<'static>> = match read.reviewers.as_slice() {
            [] => vec!["None".fg(theme.muted)],
            reviewers => {
                let parted = reviewers.iter().map(|reviewer| self.reviewer(reviewer));
                parted
                    .enumerate()
                    .flat_map(|(at, said)| (at > 0).then(|| " · ".fg(theme.muted)).into_iter().chain(said))
                    .collect()
            }
        };
        facts.push(self.fact("Reviewers", reviewers));
        if !read.labels.is_empty() {
            let labels = read.labels.iter().map(|label| one_line(self.app, label)).collect::<Vec<_>>().join(" · ");
            facts.push(self.fact("Labels", vec![labels.fg(theme.foreground)]));
        }
        facts
    }

    fn fact(&self, name: &'static str, said: Vec<Span<'static>>) -> Line {
        [format!("{name:<10} ").fg(self.theme.muted)].into_iter().chain(said).collect()
    }

    fn reviewer(&self, reviewer: &Reviewer) -> Vec<Span<'static>> {
        let theme = self.theme;
        let name = one_line(self.app, &reviewer.name).fg(theme.foreground);
        let verdict = match (reviewer.verdict, reviewer.stale) {
            (None, _) => return vec![name],
            (Some(Verdict::Approved), false) => "approved".fg(theme.success),
            (Some(Verdict::Approved), true) => "approved earlier changes".fg(theme.muted),
            (Some(Verdict::ChangesRequested), false) => "requested changes".fg(theme.error),
            (Some(Verdict::ChangesRequested), true) => "requested changes earlier".fg(theme.muted),
        };
        vec![name, " ".into(), verdict]
    }

    fn checks(&self, checks: &[PullRequestCheck]) -> Vec<Line> {
        let theme = self.theme;
        if checks.is_empty() {
            return vec![vec!["No checks reported.".fg(theme.muted)]];
        }
        let row = |check: &PullRequestCheck| {
            let (mark, said, color) = check_said(check.status, theme);
            let room = self.inside.saturating_sub(columns(self.app, said) + 3);
            let name = cut_end(self.app, &one_line(self.app, &check.name), room);
            let gap = self.inside.saturating_sub(columns(self.app, &name) + columns(self.app, said) + 2);
            vec![format!("{mark} ").fg(color), name.fg(theme.foreground), " ".repeat(gap).into(), said.fg(color)]
        };
        checks.iter().map(row).collect()
    }

    /// Newest first, leaving out what T3 Code's filter leaves out until asked for `all`: bots' remarks that give no
    /// verdict, and resolved threads and dismissed reviews.
    fn comments(&self, read: &PullRequestDetail, all: bool, threads: &mut Vec<(String, View)>) -> View {
        let theme = self.theme;
        let shown: Vec<&Discussion> = read.discussions.iter().filter(|discussion| all || kept(discussion)).collect();
        let count: usize = read.discussions.iter().map(|discussion| discussion.remarks.len()).sum();
        let hidden: usize = count - shown.iter().map(|discussion| discussion.remarks.len()).sum::<usize>();
        let hidden = (hidden > 0).then(|| format!("{hidden} hidden").fg(theme.muted));
        let mut parts = Vec::new();
        if read.discussions_cut {
            let cut = "Only part of this conversation was read; the rest is on GitHub.";
            parts.push(self.lines(vec![vec![cut.fg(theme.warning)]]));
        }
        if shown.is_empty() {
            let none = if count == 0 { "No comments yet." } else { "Every comment is a bot's or finished." };
            parts.push(self.lines(vec![vec![none.fg(theme.muted)]]));
        }
        for discussion in shown.into_iter().rev() {
            let view = self.discussion(discussion);
            threads.extend(discussion.id.clone().map(|id| (id, view.clone())));
            parts.push(view);
        }
        self.section(&format!("Comments ({count})"), hidden, parts)
    }

    fn discussion(&self, discussion: &Discussion) -> View {
        let app = self.app;
        let view = View::new(app).column().border(BorderStyle::Heavy).border_sides(Sides::NONE);
        view.padding_edge(Edge::Left, MARGIN);
        for (at, remark) in discussion.remarks.iter().enumerate() {
            let on = (at == 0).then_some(discussion).and_then(|discussion| {
                discussion.path.as_deref().map(|path| match discussion.line {
                    Some(line) => format!("{path}:{line}"),
                    None => path.to_owned(),
                })
            });
            let remark_view = View::new(app).column().padding_edge(Edge::Left, if at == 0 { 0 } else { 2 });
            let mut head = self.remark_head(remark, on.as_deref());
            if at == 0 && discussion.id.is_some() && discussion.finished {
                head.push(" · resolved".fg(self.theme.muted));
            }
            remark_view.add(&self.lines(vec![head]));
            if !remark.body.trim().is_empty() {
                remark_view.add(&View::new(app).padding_edge(Edge::Left, 2).child(&self.markdown(&remark.body, "")));
            }
            view.add(&remark_view);
        }
        if discussion.more {
            let more = vec![vec!["  More replies are on GitHub.".fg(self.theme.muted)]];
            view.add(&self.lines(more));
        }
        view
    }

    fn remark_head(&self, remark: &Remark, on: Option<&str>) -> Line {
        let theme = self.theme;
        let author = remark.author.as_deref().map_or("ghost".to_owned(), |author| one_line(self.app, author));
        let mut head: Line = vec![author.fg(theme.foreground).bold()];
        let review = match remark.review.as_deref() {
            Some("APPROVED") => Some("approved".fg(theme.success)),
            Some("CHANGES_REQUESTED") => Some("requested changes".fg(theme.error)),
            Some("DISMISSED") => Some("dismissed".fg(theme.muted)),
            Some("COMMENTED") => Some("reviewed".fg(theme.muted)),
            _ => None,
        };
        head.extend(review.into_iter().flat_map(|review| [" ".into(), review]));
        if let Some(on) = on {
            head.push(format!(" on {}", one_line(self.app, on)).fg(theme.muted));
        }
        if let Some(at) = remark.at {
            head.push(format!(" · {}", self.ago(at)).fg(theme.muted));
        }
        head
    }

    fn section(&self, name: &str, right: Option<Span<'static>>, parts: Vec<View>) -> View {
        let theme = self.theme;
        let view = View::new(self.app).column().gap(1);
        let beside = right.as_ref().map_or(0, |right| columns(self.app, &right.content) + 1);
        let name = cut_end(self.app, name, self.inside.saturating_sub(beside));
        let gap = self.inside.saturating_sub(columns(self.app, &name) + beside);
        let mut heading: Line = vec![name.fg(theme.foreground).bold()];
        heading.extend(right.into_iter().flat_map(|right| [" ".repeat(gap + 1).into(), right]));
        view.add(&self.lines(vec![heading]));
        for part in parts {
            view.add(&part);
        }
        view
    }

    fn markdown(&self, text: &str, empty: &str) -> View {
        let markdown = Markdown::new(self.app).syntax_theme(theme::syntax());
        markdown.colors(said_colors(self.theme));
        markdown.set_markdown(if text.trim().is_empty() { empty } else { text });
        View::new(self.app).child(&markdown)
    }

    fn lines(&self, lines: Vec<Line>) -> View {
        let parted: Span<'static> = "\n".into();
        let text = Text::new(self.app, "").wrap(WrapMode::Word).set_text(lines.join(&parted));
        View::new(self.app).child(&text)
    }

    /// `at` in milliseconds since the Unix epoch.
    fn ago(&self, at: u64) -> String {
        match self.now.saturating_sub(at / 1000) {
            ..60 => "just now".to_owned(),
            seconds => format!("{} ago", duration(seconds)),
        }
    }
}

/// As T3 Code's filter keeps a discussion by default: any remark in it that is a person's or gives a verdict, while the
/// discussion is not finished.
fn kept(discussion: &Discussion) -> bool {
    let verdict = |remark: &Remark| matches!(remark.review.as_deref(), Some("APPROVED" | "CHANGES_REQUESTED"));
    !discussion.finished && discussion.remarks.iter().any(|remark| !remark.bot || verdict(remark))
}

/// As T3 Code words them.
fn checks_said(checks: &[PullRequestCheck], theme: &Theme) -> (String, Color) {
    let total = checks.len();
    match checks_standing(checks) {
        None => ("No checks reported".to_owned(), theme.muted),
        Some(ChecksStanding::Failing(failed)) => (format!("{failed} of {total} failing"), theme.error),
        Some(ChecksStanding::AwaitingAction(waiting)) => {
            (format!("{waiting} {} awaiting action", plural(waiting, "check")), theme.warning)
        }
        Some(ChecksStanding::Running(running)) => (format!("{running} of {total} running"), theme.warning),
        Some(ChecksStanding::Passing(passed)) if passed == total => ("All checks passed".to_owned(), theme.success),
        Some(ChecksStanding::Passing(passed)) => (format!("{passed} of {total} passing"), theme.success),
    }
}

fn check_said(status: CheckStatus, theme: &Theme) -> (&'static str, &'static str, Color) {
    match status {
        CheckStatus::Pending => ("●", "Running", theme.warning),
        CheckStatus::ActionRequired => ("●", "Awaiting action", theme.warning),
        CheckStatus::Success => ("✓", "Passed", theme.success),
        CheckStatus::Failure => ("✗", "Failed", theme.error),
        CheckStatus::Cancelled => ("⊘", "Cancelled", theme.muted),
        CheckStatus::Skipped => ("−", "Skipped", theme.muted),
        CheckStatus::Neutral => ("○", "Neutral", theme.muted),
    }
}

fn plural(count: usize, noun: &str) -> String {
    if count == 1 { noun.to_owned() } else { format!("{noun}s") }
}

fn capitalized(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

impl CompanionPane for PullRequestPane {
    fn view(&self) -> &View {
        &self.view
    }

    fn room(&self) -> &Room {
        &self.room
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in the pull request", self.named.all())
    }

    fn kind(&self) -> Reach {
        Reach::PULL_REQUEST
    }

    fn holds_keys(&self) -> bool {
        self.asking.is_some()
    }

    /// Read anew as it opens, it draws what the thread holds then.
    fn engaged(&mut self, app: &App, around: &mut companions::PaneSurroundings) {
        self.among = true;
        self.drawn = self.held(&around.model());
        self.weighed = self.drawn.readings.clone();
        self.read_again(app, around);
    }

    fn focus(&self, app: &App) {
        PullRequestPane::focus(self, app);
    }

    fn key(&mut self, app: &App, key: &KeyEvent, around: &mut companions::PaneSurroundings) -> Keyed {
        let watch = self.watch(&around.model());
        let (took, asked) = PullRequestPane::key(self, app, key, watch);
        match asked {
            Some(PullRequestPaneRequest::Read) => self.read_again(app, around),
            Some(PullRequestPaneRequest::Changes) => self.read_changes(app, None, around),
            Some(PullRequestPaneRequest::Close) => {
                around.close();
                return Keyed::Took;
            }
            Some(PullRequestPaneRequest::Act(act)) => self.act(app, act, around),
            None => self.read_more(app, around),
        }
        Keyed::of(took)
    }

    fn point(&mut self, app: &App, row: RowClick, around: &mut companions::PaneSurroundings) -> Option<PointerAction> {
        let pointed = PullRequestPane::point(self, row);
        self.read_more(app, around);
        pointed
    }

    /// Its bar names it as the details do, and says how it stands as last read.
    fn draw(&mut self, app: &App, model: &Model, drawing: &PaneDrawFacts) {
        let theme = app.theme();
        let lit = model.has_keys();
        let others = [drawing.key(Command::Threads), drawing.key(Command::NextPane)];
        // Until it is read, what the daemon last synced of it stands in.
        let thread = model.thread_shown();
        let linked = thread.as_ref().and_then(|thread| self.id.in_thread(thread));
        let synced = linked.and_then(|link| link.snapshot.as_ref());
        let lines = synced.and_then(|snapshot| snapshot.lines).map(|lines| (lines.added, lines.removed));
        let number = self.id.number();
        let title = match self.title().or_else(|| synced.map(|snapshot| snapshot.title.as_str())) {
            Some(title) => format!("#{number} {}", one_line(app, title)),
            None => format!("Pull request #{number}"),
        };
        let standing = self.standing().or(linked.and_then(PullRequestLink::standing));
        drop(thread);
        let status = match (model.down(model.on()), self.changes_status(), standing) {
            (Some(down), ..) => down.to_owned(),
            (None, Some(changes), _) => changes,
            (None, None, Some(standing)) => standing_word(standing, &theme).0.to_owned(),
            (None, None, None) => "reading".to_owned(),
        };
        let (now, watch) = (model.now(), self.watch(model));
        PullRequestPane::draw(
            self,
            app,
            PullRequestSurroundings { title: &title, status: &status, lit, others, now, watch, lines },
        );
    }

    /// Kept closed, it waits only on its act, whose answer shows once it opens again, and reads again then.
    fn released(&mut self, around: &mut companions::PaneSurroundings) {
        self.among = false;
        self.asking.take_if(|asking| !matches!(asking, PullRequestPrompt::Write(_)));
        let reads =
            [self.asked.take(), self.changes_asked.take(), self.more.as_mut().and_then(|(_, asked)| asked.take())];
        for asked in reads.into_iter().flatten() {
            around.stop_hearing(asked);
        }
    }

    fn reconnected(&mut self, app: &App, around: &mut companions::PaneSurroundings) {
        self.read_again(app, around);
    }
}

impl Feature for PullRequestPane {
    /// The daemon reads it apart from the pane, as it keeps linked pull requests current, and the pane reads it again
    /// where the daemon's reading says what its own does not; and its pane offers to start or stop the watch by how the
    /// thread holds it. A pull request both linked and found on the branch is read apart in each, so only the one that
    /// moved is compared.
    fn refresh(&mut self, app: &App, cx: &mut dyn Context) -> bool {
        let held = self.held(&cx.model());
        // What the daemon reads while the pane's own read is in flight is weighed against that read's answer.
        if self.asked.is_none() && held.readings != self.weighed {
            let reads = held.readings.moved_from(&self.weighed).any(|reading| self.differs(reading));
            self.weighed = held.readings.clone();
            if reads {
                self.read(app, cx);
            }
        }
        if held == self.drawn {
            return false;
        }
        self.drawn = held;
        true
    }

    /// Each part takes only the answer to its own latest request.
    fn heard(&mut self, app: &App, ticket: Ticket, _machine: Machine, answer: Answer, cx: &mut dyn Context) {
        let response = match answer {
            Answer::Response(Response::PullRequest(response)) => response,
            Answer::Response(_) => return,
            Answer::Dropped => return self.dropped(app, ticket, cx),
        };
        match response {
            PullRequestResponse::Detail(read) => {
                self.read_answered(app, ticket, read.as_deref().map_err(String::as_str), cx)
            }
            PullRequestResponse::Diff(read) => {
                let read = read.as_ref().map(|DiffPage { diff, more }| (diff, *more)).map_err(String::as_str);
                self.changes_read(app, ticket, read, cx);
            }
            PullRequestResponse::Acted(acted) => {
                self.acted_heard(app, ticket, acted.as_ref().map_err(String::as_str), cx)
            }
        }
    }
}

impl PullRequestPane {
    pub fn read(&mut self, app: &App, cx: &mut dyn Context) {
        let model = cx.model();
        let Some(thread) = model.shown().filter(|thread| model.up(thread.machine)) else { return };
        let now = model.now();
        if let Some(replaced) = self.asked.take() {
            cx.stop_hearing(replaced);
        }
        let ticket = cx.daemons().read_pull_request(self.id.at(thread)).ok();
        if let Some(ticket) = ticket {
            cx.hear(ticket);
        }
        self.ask(ticket, now);
        if ticket.is_none() {
            self.unanswered(app, DROPPED);
        }
    }

    /// As T3 Code's refresh reads its code tab again once it has shown.
    fn read_again(&mut self, app: &App, cx: &mut dyn Context) {
        let changes = self.reads_changes();
        self.read(app, cx);
        if changes {
            self.read_changes(app, None, cx);
        }
    }

    /// Where its changes come a page at a time and the user has come near the last file read.
    fn read_more(&mut self, app: &App, cx: &mut dyn Context) {
        if let Some(page) = self.wants_more() {
            self.read_changes(app, Some(page), cx);
        }
    }

    fn read_changes(&mut self, app: &App, page: Option<u32>, cx: &mut dyn Context) {
        let model = cx.model();
        let Some(thread) = model.shown() else { return };
        let up = model.up(thread.machine);
        // Asked from the first page, they are read anew, and what was asked of them before is no longer waited on.
        if page.is_none() {
            let replaced = [self.changes_asked.take(), self.more.and_then(|(_, asked)| asked)];
            for asked in replaced.into_iter().flatten() {
                cx.stop_hearing(asked);
            }
        }
        let ticket = up.then(|| cx.daemons().read_pull_request_diff(self.id.at(thread), page).ok()).flatten();
        if let Some(ticket) = ticket {
            cx.hear(ticket);
        }
        let why = if up { DROPPED } else { UNREACHED };
        match (page, ticket) {
            (Some(_), Some(ticket)) => self.ask_more(ticket),
            (Some(_), None) => self.more_unanswered(app, why),
            (None, ticket) => {
                self.ask_changes(ticket);
                if ticket.is_none() {
                    self.changes.unanswered(app, why);
                }
            }
        }
    }

    fn read_answered(
        &mut self,
        app: &App,
        ticket: Ticket,
        said: Result<&PullRequestDetail, &str>,
        cx: &mut dyn Context,
    ) {
        if self.answered(app, ticket, said) {
            self.read_changes(app, None, cx);
        }
    }

    fn changes_read(
        &mut self,
        app: &App,
        ticket: Ticket,
        said: Result<(&Diff, Option<u32>), &str>,
        cx: &mut dyn Context,
    ) {
        if self.changes_answered(app, ticket, said) {
            self.read_more(app, cx);
        }
    }

    fn held(&self, model: &Model) -> Held {
        let thread = model.thread_shown();
        let snapshot = |link: Option<&PullRequestLink>| link.and_then(|link| link.snapshot.clone());
        let linked = thread.as_ref().and_then(|thread| thread.pull_requests.iter().find(|link| self.id.names(link)));
        let found =
            thread.as_ref().and_then(|thread| thread.branch_pull_request.as_ref()).filter(|link| self.id.names(link));
        let readings = Readings { linked: snapshot(linked), found: snapshot(found) };
        Held { thread: model.shown(), readings, watch: self.watch(model) }
    }

    /// Whether the thread's agent watches it, where the thread can watch it or does.
    fn watch(&self, model: &Model) -> Option<bool> {
        let thread = model.thread(model.shown()?)?;
        let watching = self.id.in_thread(&thread).is_some_and(|link| link.watching().is_some());
        (watching || thread.allows(Action::Watch)).then_some(watching)
    }

    fn act(&mut self, app: &App, act: PullRequestAct, cx: &mut dyn Context) {
        let model = cx.model();
        let Some(thread) = model.shown() else { return };
        let up = model.up(thread.machine);
        let ticket = up.then(|| cx.daemons().act_on_pull_request(self.id.at(thread), act.clone()).ok()).flatten();
        if let Some(ticket) = ticket {
            cx.hear(ticket);
        }
        self.acting(app, ticket, act);
        if ticket.is_none() {
            self.refocus(app, &cx.model());
        }
    }

    /// Among the panes, it reads again, as T3 Code does after an action; kept closed, it does once it opens.
    fn acted_heard(
        &mut self,
        app: &App,
        ticket: Ticket,
        said: Result<&PullRequestActOutcome, &str>,
        cx: &mut dyn Context,
    ) {
        if self.acted(app, ticket, said) && self.among {
            self.read_again(app, cx);
            self.refocus(app, &cx.model());
        }
    }

    /// The link dropped before the daemon answered. The pull request as last read stays, and is read again once the
    /// link is back.
    fn dropped(&mut self, app: &App, ticket: Ticket, cx: &mut dyn Context) {
        let changes = [self.changes_asked, self.more.and_then(|(_, asked)| asked)];
        if self.acting.as_ref().is_some_and(|(acting, _)| *acting == ticket) {
            self.act_unanswered(app, DROPPED);
            self.refocus(app, &cx.model());
        } else if changes.contains(&Some(ticket)) {
            self.changes_unanswered(app, DROPPED);
        }
    }

    /// A box whose post failed takes the keyboard back, where its pane has the keys.
    fn refocus(&self, app: &App, model: &Model) {
        if model.has_keys() {
            PullRequestPane::focus(self, app);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::*;
    use lithium_protocol::request;
    use lithium_protocol::{
        Change, ClientMessage, Contents, DaemonLine, Diff, DiffPage, Discussion, Failure, FileDiff, LinkSource,
        MergeMethod, PullRequestAccess, PullRequestAct, PullRequestDetail, PullRequestLink, PullRequestSnapshot,
        PullRequestState, Remark, RequestId, Since, Thread, ThreadEvent,
    };
    use opentui::testing::TestApp;

    fn detail(updated: u64) -> PullRequestDetail {
        PullRequestDetail {
            url: "https://github.com/someone/project/pull/7".to_owned(),
            title: "Run the checks".to_owned(),
            state: PullRequestState::Open,
            is_draft: false,
            author: None,
            head_branch: "checks".to_owned(),
            base_branch: "main".to_owned(),
            head: Some("abcdef1234567890".to_owned()),
            merge_methods: vec![MergeMethod::Merge, MergeMethod::Squash],
            access: PullRequestAccess { writes: true, updates: true, authored: false },
            updated: Some(updated),
            changed_files: 1,
            additions: 1,
            deletions: 0,
            labels: Vec::new(),
            body: String::new(),
            checks: Vec::new(),
            reviewers: Vec::new(),
            discussions: Vec::new(),
            discussions_cut: false,
        }
    }

    fn changed(path: &str) -> Diff {
        let hunks = Contents::Hunks("@@ -0,0 +1 @@\n+one\n".to_owned());
        let file = FileDiff { path: path.to_owned(), from: None, change: Change::Added, lines: None, contents: hunks };
        Diff { since: Since::PullRequest, files: vec![file], cut: Vec::new() }
    }

    fn changes(request: RequestId, path: &str) -> DaemonLine {
        lithium_testing::reply(request, Ok(DiffPage { diff: changed(path), more: None }))
    }

    fn asked(changes: bool) -> Vec<RequestId> {
        let asked = requests().into_iter().filter_map(|(request, message)| match message {
            ClientMessage::PullRequest(request::PullRequest { .. }) if !changes => Some(request),
            ClientMessage::PullRequestDiff(request::PullRequestDiff { .. }) if changes => Some(request),
            _ => None,
        });
        asked.collect()
    }

    fn read(request: RequestId, pull_request: PullRequestDetail) -> DaemonLine {
        lithium_testing::reply(request, Ok(pull_request))
    }

    fn linked() -> Thread {
        let mut thread = earlier();
        thread.pull_requests = vec![PullRequestLink {
            host: "github.com".to_owned(),
            repository: "someone/project".to_owned(),
            number: 7,
            url: "https://github.com/someone/project/pull/7".to_owned(),
            source: LinkSource::Agent,
            snapshot: None,
            watch: None,
            linked: None,
        }];
        thread
    }

    #[test]
    fn its_changes_are_read_again_once_it_is_seen_to_have_changed_and_an_older_read_never_shows() {
        let (app, _) = showing(COVERED, 24, linked());
        let give = |line: DaemonLine| {
            app.proxy().send(line).unwrap();
            settled(&app)
        };
        let read = |updated: u64| {
            let request = *asked(false).last().expect("the pull request was asked for");
            give(read(request, detail(updated)))
        };
        let synced = |title: &str| {
            let snapshot = PullRequestSnapshot {
                state: PullRequestState::Open,
                title: title.to_owned(),
                head_branch: "checks".to_owned(),
                base_branch: "main".to_owned(),
                is_draft: false,
                lines: None,
                ended: None,
            };
            let (host, repository) = ("github.com".to_owned(), "someone/project".to_owned());
            give(said_of_thread(event(ThreadEvent::PullRequestSynced { host, repository, number: 7, snapshot })))
        };
        app.press("alt+p");
        read(1000);
        app.press("c");
        settled(&app);
        let first = asked(true)[0];
        give(changes(first, "before.rs"));
        synced("Renamed");
        let unchanged = read(1000);
        synced("Renamed again");
        read(2000);
        let late = give(changes(first, "late.rs"));
        let second = *asked(true).last().unwrap();
        let after = give(changes(second, "after.rs"));

        assert!(unchanged.contains("before.rs"), "{unchanged}");
        assert_eq!(asked(true).len(), 2);
        assert!(!late.contains("late.rs"), "{late}");
        assert!(after.contains("after.rs"), "{after}");
    }

    #[test]
    fn files_that_come_a_page_at_a_time_are_read_on_once_the_last_one_read_is_chosen() {
        let app = opened(detail(1000));
        app.press("c");
        settled(&app);
        let pages = || {
            let pages = requests().into_iter().filter_map(|(request, message)| match message {
                ClientMessage::PullRequestDiff(request::PullRequestDiff { page, .. }) => Some((request, page)),
                _ => None,
            });
            pages.collect::<Vec<_>>()
        };
        let give = |request: RequestId, path: &str, more: Option<u32>| {
            let diff = changed(path);
            app.proxy().send(lithium_testing::reply(request, Ok(DiffPage { diff, more }))).unwrap();
            settled(&app)
        };
        let (first, _) = pages()[0];
        give(first, "first.rs", Some(2));
        let &(second, page) = pages().last().unwrap();
        let both = give(second, "second.rs", None);

        assert_eq!(page, Some(2));
        assert!(both.contains("first.rs") && both.contains("second.rs"), "{both}");
        assert_eq!(pages().len(), 2);
    }

    fn opened(read: PullRequestDetail) -> TestApp {
        // Wide enough that the pane is beside the page, as it is in use.
        let (app, _) = showing(170, 30, linked());
        app.press("alt+p");
        let request = *asked(false).last().expect("the pull request was asked for");
        app.proxy().send(self::read(request, read)).unwrap();
        settled(&app);
        app
    }

    fn act() -> (RequestId, PullRequestAct) {
        let mut acts = requests().into_iter().filter_map(|(request, message)| match message {
            ClientMessage::PullRequestAct(request::PullRequestAct { act, .. }) => Some((request, act)),
            _ => None,
        });
        acts.next_back().expect("an act was sent")
    }

    #[test]
    fn a_merge_is_by_the_way_marked_and_pinned_to_the_head_that_was_read() {
        let app = opened(detail(1000));
        app.press("m");
        app.press("down");
        let snapshot = PullRequestSnapshot {
            state: PullRequestState::Open,
            title: "Run every check".to_owned(),
            head_branch: "checks".to_owned(),
            base_branch: "main".to_owned(),
            is_draft: false,
            lines: None,
            ended: None,
        };
        let (host, repository) = ("github.com".to_owned(), "someone/project".to_owned());
        app.proxy().send(event(ThreadEvent::PullRequestSynced { host, repository, number: 7, snapshot })).unwrap();
        settled(&app);
        let request = *asked(false).last().unwrap();
        let mut moved = detail(2000);
        moved.title = "Run every check again".to_owned();
        moved.head = Some("0123456789abcdef".to_owned());
        app.proxy().send(read(request, moved)).unwrap();
        let reread = settled(&app);
        app.press("enter");
        app.press("right");
        app.press("enter");
        settled(&app);

        let (_, merge) = act();
        let head = "abcdef1234567890".to_owned();
        assert!(reread.contains("Run every check again"), "{reread}");
        assert_eq!(merge, PullRequestAct::Merge { method: MergeMethod::Squash, head });
    }

    #[test]
    fn a_reply_that_is_not_posted_keeps_what_was_written_through_its_pane_closing() {
        let mut read = detail(1000);
        let remark =
            Remark { author: Some("reviewer".to_owned()), bot: false, body: "Why?".to_owned(), at: None, review: None };
        let discussion = Discussion {
            id: Some("RT_1".to_owned()),
            path: Some("src/main.rs".to_owned()),
            line: Some(12),
            finished: false,
            remarks: vec![remark],
            more: false,
        };
        read.discussions = vec![discussion];
        let app = opened(read.clone());
        app.press("tab");
        app.press("enter");
        app.type_text("Because it cannot fail");
        app.press("enter");
        settled(&app);
        let (request, reply) = act();
        let reason = "HTTP 403".to_owned();
        app.proxy().send(lithium_testing::reply::<()>(request, Err(Failure::failed(reason)))).unwrap();
        app.press("alt+p");
        app.press("alt+p");
        let again = *asked(false).last().unwrap();
        app.proxy().send(self::read(again, read)).unwrap();
        let frame = settled(&app);

        let body = "Because it cannot fail".to_owned();
        assert_eq!(reply, PullRequestAct::Reply { discussion: "RT_1".to_owned(), body });
        assert!(frame.contains("Because it cannot fail"), "{frame}");
    }

    #[test]
    fn tab_in_a_box_being_written_in_leaves_its_words_there() {
        let app = opened(detail(1000));
        app.press("enter");
        app.type_text("All");
        app.press("tab");
        app.type_text(" of");
        app.press("shift+tab");
        app.type_text(" it");
        app.press("enter");
        settled(&app);

        assert_eq!(act().1, PullRequestAct::Comment { body: "All of it".to_owned() });
    }
}
