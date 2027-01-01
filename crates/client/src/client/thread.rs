//! A thread: following it, acting on it, answering what it asks, rewinding it, and the side chats beside it. What the
//! library holds of each thread followed is read as [`OfThread`], which the library's thread publishes itself, as it
//! keeps what a view needs to name what changed.

use super::{Client, Snapshot, Ticket};
use crate::agents::{Lineage, Locates, listed_title};
use crate::changes::{self, Mutations};
use crate::chooser::Part;
use crate::conversation::activity::{self, Activity, Seen};
use crate::conversation::rows::{Around, Edit, Rows};
use crate::conversation::words::one_line;
use crate::conversation::{Visibility, steps};
use crate::daemons::{self, NextMessage, OnItsWay, Since, ThreadSnapshot, Under};
use crate::machine::{Machine, ProjectAt, ThreadAt};
use crate::page_bar;
use crate::review::{self, DelegatedPrivate, DelegatedRequest};
use crate::revision::Revision;
use crate::standing::ThreadStanding;
use lithium_protocol::{
    Answer, Item, ItemId, OrganizeAction, PrivateRequest, Reply, SecretValue, Selection, SendId, Task, Thread,
    ThreadId, ThreadOutline,
};
use std::sync::Arc;

/// The commands, each as [`daemons::Daemons`]' own says.
impl Client {
    /// The thread is followed from now until the app shows it or releases it, however long after the answer the app
    /// does so. So is one forked or started for the app, or a side chat opened, from the answer that names it.
    pub fn open(&self, at: ThreadAt) -> Ticket {
        self.post(move |owner| owner.hold(at));
        self.ask(move |daemons| daemons.open(at))
    }

    /// Of a thread opened, forked or started for the app that it will not show. Nothing typed or sent on it is lost:
    /// the library follows it while that needs it, and leaves it once nothing does. A thread the daemon no longer has
    /// the library lets go of itself, as [`super::Notice::Gone`] and [`super::Notice::NotReopened`] say.
    pub fn release(&self, at: ThreadAt) {
        self.post(move |owner| owner.release(at));
    }

    pub fn resume_thread(&self, at: ThreadAt) -> Ticket {
        self.ask(move |daemons| daemons.resume_thread(at))
    }

    pub fn stop_thread(&self, at: ThreadAt) -> Ticket {
        self.ask(move |daemons| daemons.stop_thread(at))
    }

    pub fn interrupt_turn(&self, at: ThreadAt, turn: ItemId) -> Ticket {
        self.ask(move |daemons| daemons.interrupt_turn(at, turn))
    }

    pub fn stop_subagent(&self, at: ThreadAt, task: u32) -> Ticket {
        self.ask(move |daemons| daemons.stop_subagent(at, task))
    }

    pub fn answer_request(&self, at: ThreadAt, item: ItemId, answer: Answer) -> Ticket {
        self.ask(move |daemons| daemons.answer_request(at, item, answer))
    }

    pub fn reply_to_questions(&self, at: ThreadAt, item: ItemId, first: u32, replies: Vec<Reply>) -> Ticket {
        self.ask(move |daemons| daemons.reply_to_questions(at, item, first, replies))
    }

    pub fn reply_privately(&self, at: ThreadAt, request: SendId, value: Option<SecretValue>) -> Ticket {
        self.ask(move |daemons| daemons.reply_privately(at, request, value))
    }

    /// What the thread's next message runs on.
    pub fn choose(&self, at: ThreadAt, agent: String, selection: Selection) {
        self.change(move |daemons| daemons.choose(at, agent, selection));
    }

    /// As [`daemons::Daemons::apply_choice`].
    pub fn apply_choice(&self, thread: Option<ThreadAt>, agent: String, selection: Selection, part: Part) {
        self.change(move |daemons| daemons.apply_choice(thread, agent, selection, part));
    }

    pub fn organize_thread(&self, at: ThreadAt, change: OrganizeAction) -> Ticket {
        self.ask(move |daemons| daemons.organize_thread(at, change))
    }

    pub fn fork_thread(&self, at: ThreadAt, reply: ItemId) -> Ticket {
        self.make(move |daemons| daemons.fork_thread(at, reply))
    }

    pub fn delete_thread(&self, at: ThreadAt, remove_worktree: bool) -> Ticket {
        self.ask(move |daemons| daemons.delete_thread(at, remove_worktree))
    }

    pub fn find_removable_worktree(&self, at: ThreadAt) -> Ticket {
        self.ask(move |daemons| daemons.find_removable_worktree(at))
    }

    pub fn mark_seen(&self, at: ThreadAt, turn: ItemId) -> Ticket {
        self.ask(move |daemons| daemons.mark_seen(at, turn))
    }

    pub fn mark_unread(&self, at: ThreadAt) -> Ticket {
        self.ask(move |daemons| daemons.mark_unread(at))
    }

    pub fn regenerate_title(&self, at: ThreadAt) -> Ticket {
        self.ask(move |daemons| daemons.regenerate_title(at))
    }

    pub fn look_at_thread(&self, at: ThreadAt) -> Ticket {
        self.ask(move |daemons| daemons.look_at_thread(at))
    }

    /// The thread shows as [`OfThread::rewinding`] until the daemon answers.
    pub fn rewind(&self, at: ThreadAt, message: ItemId, files: bool) -> Ticket {
        self.ask(move |daemons| daemons.rewind(at, message, files))
    }

    pub fn open_side_chat(&self, parent: ThreadAt) -> Ticket {
        self.make(move |daemons| daemons.open_side_chat(parent))
    }

    pub fn side_chat(&self, parent: ThreadAt, text: String) -> Ticket {
        self.make(move |daemons| daemons.side_chat(parent, &text))
    }
}

impl Snapshot {
    /// Of a thread the library holds a copy of: one shown, or one something sent or typed holds open.
    pub fn thread(&self, at: ThreadAt) -> Option<Arc<OfThread>> {
        self.threads.get(&at).cloned()
    }

    /// Whether something sent to a thread, or to start one, has yet to show its daemon took it. It is held in memory alone
    /// until then, so an app its system is about to hold still asks for time to finish.
    pub fn sending(&self) -> bool {
        self.new_thread.starting || self.threads.values().any(|of| of.unsettled())
    }

    /// Every thread a copy is held of.
    pub fn threads(&self) -> Vec<ThreadAt> {
        self.threads.keys().copied().collect()
    }

    fn outlined(&self, at: ThreadAt) -> Option<&Outlined> {
        self.outlines.get(&at)
    }

    fn under(&self, at: ThreadAt) -> Vec<Under> {
        let Some(of) = self.thread(at) else { return Vec::new() };
        daemons::under(&of.thread(), |child| Some(self.outlined(ThreadAt::new(at.machine, child))?.outline.clone()))
    }

    /// The threads of the unended tasks under the thread, on its machine, as far down as an outline is held of each.
    pub fn delegated(&self, at: ThreadAt) -> Vec<ThreadId> {
        self.under(at).into_iter().map(|(child, _)| child).collect()
    }

    /// As [`changes::mutations`], of a thread a copy is held of.
    pub fn mutations(&self, at: ThreadAt) -> Option<Mutations> {
        Some(changes::mutations(&self.thread(at)?.thread(), self.under(at)))
    }

    /// The request or question as it still stands open, of a thread whose copy or outline is held.
    pub fn asked(&self, at: ThreadAt, item: ItemId) -> Option<Item> {
        let copy = self.thread(at).map(|of| of.thread());
        review::asked(copy.as_deref(), self.outlined(at).map(|held| &*held.outline), item)
    }

    /// What the thread asks privately, while its daemon can be reached and says so on the current connection.
    pub fn private_request(&self, at: ThreadAt) -> Option<Box<PrivateRequest>> {
        if !self.up(at.machine) {
            return None;
        }
        let copy = self.thread(at).filter(|of| of.follows()).map(|of| of.thread());
        let outline = self.outlined(at).filter(|held| held.follows).map(|held| &*held.outline);
        review::asked_privately(copy.as_deref(), outline)
    }

    /// The agents of a thread a copy is held of, as the agents' view and the details column list them. `now` is in
    /// seconds since the Unix epoch.
    pub fn lineage(&self, at: ThreadAt, now: u64) -> Option<Lineage> {
        let thread = self.thread(at)?.thread();
        let children = Children { snapshot: self, on: at.machine };
        Some(Lineage::for_thread(&thread, at.machine, &self.list(), &children, now))
    }

    /// What asks in the threads under the thread, of those the current connection follows, as [`review::delegated`] says.
    pub fn asks_under(&self, at: ThreadAt) -> (Vec<DelegatedRequest>, Option<DelegatedPrivate>) {
        let followed = |child| self.outlined(ThreadAt::new(at.machine, child)).is_some_and(|held| held.follows);
        review::delegated(self.under(at).into_iter().filter(|(child, _)| followed(*child)))
    }

    /// What the head of the thread's page says of it.
    pub fn page_head(&self, at: ThreadAt) -> PageHead {
        let (list, family) = (self.list(), self.family());
        let listed = list.threads.get(&at);
        // Not yet held, as while the app catches up: the list still names it.
        let Some(of) = self.thread(at) else {
            let title = listed.map(|thread| listed_title(thread)).unwrap_or_default();
            return PageHead { title: title.to_owned(), catching_up: true, ..PageHead::default() };
        };
        let thread = of.thread();
        let activity = match of.rewinding() {
            true => page_bar::Activity::Rewinding,
            false => page_bar::activity(&thread, at.machine, &family, &list, &self.roster(), || self.delegated(at)),
        };
        // As its row in the list of threads tells it, by what its family is doing.
        let stands = listed.map(|thread| {
            let (activity, current) = (family.activity(&list, at), list.activity_current(at.machine));
            ThreadStanding::listed(thread.state, thread.unseen, &activity, current, false)
        });
        PageHead {
            title: one_line(&list.titled(at.machine, &thread)),
            project: self.project_title(ProjectAt::new(at.machine, thread.project)).unwrap_or_default(),
            activity,
            stands,
            catching_up: !of.follows(),
        }
    }

    /// What brings a view given `rows` so far up to the thread as its copy stands, where one is held. `now` is in
    /// milliseconds since the Unix epoch.
    pub fn follow_rows(&self, at: ThreadAt, rows: &mut Rows, now: u64) -> Option<Vec<Edit>> {
        let of = self.thread(at)?;
        let children = Children { snapshot: self, on: at.machine };
        let on_their_way = &of.standing.on_their_way;
        let around = Around { locates: &children, reachable: of.follows(), on_their_way, now };
        Some(rows.follow(&of.thread(), &around))
    }
}

/// What the head of a thread's page says of it.
#[derive(Default)]
pub struct PageHead {
    /// On one line, and empty where the thread has none.
    pub title: String,
    pub project: String,
    pub activity: page_bar::Activity,
    /// As its row in the list of threads stands, which [`page_bar::marked`] marks the page by.
    pub stands: Option<ThreadStanding>,
    /// The thread is not held, or not followed by the current connection.
    pub catching_up: bool,
}

/// Where the tasks of a thread on `on` delegated to, as the snapshot knows the group.
struct Children<'a> {
    snapshot: &'a Snapshot,
    on: Machine,
}

impl Locates for Children<'_> {
    fn of(&self, task: &Task) -> Option<ThreadAt> {
        self.snapshot.child(self.on, task.clone())
    }

    fn model(&self, task: &Task) -> Option<String> {
        self.snapshot.child_model(self.on, task.clone())
    }

    fn remote_name(&self, task: &Task) -> Option<String> {
        self.snapshot.child_machine_name(self.on, task.clone())
    }
}

/// The outline of a thread at work under one shown.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Outlined {
    pub(super) outline: Arc<ThreadOutline>,
    /// Whether the current connection follows it.
    pub(super) follows: bool,
}

/// A thread's copy as it stood, and what the library holds of it besides.
#[derive(Clone, Debug)]
pub struct OfThread {
    copy: ThreadSnapshot,
    /// Added to the copy's revisions, so that no revision of a copy that replaced another is one of the other's.
    base: Revision,
    standing: Standing,
}

/// What the library holds of a thread besides its copy.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Standing {
    next: NextMessage,
    follows: bool,
    on_their_way: Vec<OnItsWay>,
    rewinding: bool,
    submitting_compaction: bool,
}

impl Standing {
    pub(super) fn read(daemons: &daemons::Daemons, at: ThreadAt) -> Self {
        Self {
            next: daemons.runs_next(at),
            follows: daemons.follows(at),
            on_their_way: daemons.on_their_way(at),
            rewinding: daemons.rewinding(at),
            submitting_compaction: daemons.submitting_compaction(at),
        }
    }
}

impl OfThread {
    pub(super) fn new(copy: ThreadSnapshot, base: Revision, standing: Standing) -> Self {
        Self { copy, base, standing }
    }

    /// Whether the library holds of it what `standing` says.
    pub(super) fn stands(&self, standing: &Standing) -> bool {
        self.standing == *standing
    }

    pub fn thread(&self) -> Arc<Thread> {
        self.copy.thread()
    }

    /// What a view that draws from it keeps, to ask [`OfThread::since`] when next it draws.
    pub fn revision(&self) -> Revision {
        self.base.past(self.copy.revision())
    }

    /// What changed of the thread since a view drew it at `drawn`: every change is named, however many notices the
    /// view let pass. A view that never drew it, or drew a copy this one replaced, draws it afresh.
    pub fn since(&self, drawn: Revision) -> Since {
        match drawn.beyond(self.base) {
            Some(drawn) => self.copy.since(drawn),
            None => Since::Afresh,
        }
    }

    /// The agent its next message would run on.
    pub fn agent(&self) -> Option<String> {
        self.standing.next.agent.clone()
    }

    /// What its next message would run on, where its agent takes a choice.
    pub fn selection(&self) -> Option<Selection> {
        self.standing.next.selection.clone()
    }

    pub fn runs_next(&self) -> &NextMessage {
        &self.standing.next
    }

    /// What the line of what its agent is doing says, where `visibility` is in force.
    pub fn activity(&self, visibility: Visibility) -> Option<Activity> {
        let thread = self.thread();
        let left_out = steps::left_out_by(&thread, visibility);
        let (reachable, submitting_compaction) = (self.follows(), self.submitting_compaction());
        activity::now(&thread, &Seen { reachable, submitting_compaction, visibility, left_out: &left_out })
    }

    /// Whether the current connection follows it, and so whether anything can be done to it.
    pub fn follows(&self) -> bool {
        self.standing.follows
    }

    /// Whether something sent to it has yet to show the daemon took it.
    pub fn unsettled(&self) -> bool {
        !self.standing.on_their_way.is_empty()
    }

    /// Whether it is being rewound, asked from here.
    pub fn rewinding(&self) -> bool {
        self.standing.rewinding
    }

    /// Whether a compaction asked from here has yet to show in the thread or be refused.
    pub fn submitting_compaction(&self) -> bool {
        self.standing.submitting_compaction
    }
}
