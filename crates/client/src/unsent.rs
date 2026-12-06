//! What the user typed that no daemon has taken: the draft of every box, on screen or not, the messages kept from
//! threads no page can come back to, the new thread's choices, and its start, which holds its first message until the
//! thread is made. An app's box tells [`Unsent::type_in`] of each change and reads a draft as its box comes on screen;
//! whatever else changes a draft is done here, and the app puts the draft back in its box.

use crate::comments::{self, Comment, MessageContext, ThreadReference};
use crate::drafts::{Drafts, SavedDraft};
use crate::machine::{Machine, ThreadAt};
use crate::new_thread::NewThread;
use lithium_protocol::{
    ClientMessage, Defaults, ItemId, NewWorktree, RuntimeMode, Selection, SendId, ThreadId, Upload,
};
use std::collections::HashMap;
use std::sync::Arc;

/// Whose box a draft is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DraftOf {
    Thread(ThreadAt),
    /// The page's, as it shows a thread not yet started.
    New,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    /// With an `edit`, what the box held before that edit began.
    pub text: String,
    pub files: Vec<Upload>,
    /// On the thread's changes, for its next message.
    pub contexts: Vec<MessageContext>,
    pub edit: Option<Edit>,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.files.is_empty() && self.contexts.is_empty() && self.edit.is_none()
    }

    /// What the box shows: the edit while there is one.
    pub fn shown(&self) -> &str {
        self.edit.as_ref().map_or(&self.text, |edit| &edit.typed)
    }

    /// Files attached or contexts, which go with the message as its text does.
    pub fn carries(&self) -> bool {
        !self.files.is_empty() || !self.contexts.is_empty()
    }

    /// What was in the box stays, after what is put in.
    fn put(&mut self, texts: Vec<String>, mut files: Vec<Upload>, mut contexts: Vec<MessageContext>) {
        self.text = above(texts, &self.text);
        files.append(&mut self.files);
        self.files = files;
        contexts.append(&mut self.contexts);
        self.contexts = contexts;
    }
}

/// An edit of one of the thread's waiting messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub message: ItemId,
    /// As the daemon holds it, with its contexts.
    pub original: String,
    /// What the box holds of it.
    pub typed: String,
}

impl Edit {
    /// Whether the box holds anything of it but its words as sent.
    pub(crate) fn changed(&self) -> bool {
        self.typed != comments::typed(&self.original) && !self.typed.trim().is_empty()
    }
}

/// What became of an edit of a waiting message as its box came back on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditTakenUp {
    /// Its message still waits, and the box holds the edit.
    Editing(ItemId),
    /// Its message no longer waits, and nothing of the edit was kept.
    Ended,
    /// Its message no longer waits, and its words are above the draft.
    InBox,
}

/// How an edit of a waiting message ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditEnd {
    Saved,
    Cancelled,
    Removed,
    SentNow,
}

/// Oldest first, until the user takes each back into a box.
#[derive(Clone, Debug, PartialEq)]
pub struct KeptMessage {
    pub text: String,
    pub files: Vec<Upload>,
    pub contexts: Vec<MessageContext>,
    pub whose: Whose,
}

/// What a kept message was typed for, for the app to name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Whose {
    /// A thread the daemon no longer has, for `why`, in words for the user. `on` names its machine where it is not
    /// this one.
    Gone { at: ThreadAt, on: Option<String>, title: String, folder: String, agent: String, why: String },
    /// A new thread left before it started.
    Unstarted { machine: Machine, on: Option<String>, folder: String, agent: Option<String> },
}

/// What a new thread starts with, as the user sent its first message.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StartChoice {
    pub(crate) folder: String,
    /// `None` where the daemon has yet to list its agents, which then starts it on its first.
    pub(crate) agent: Option<String>,
    /// `None` where its agent does not take the user's choice, or was not yet known.
    pub(crate) selection: Option<Selection>,
    pub(crate) worktree: Option<NewWorktree>,
    /// In no project, so that its first message goes with the start.
    pub(crate) alone: bool,
}

/// Held from the user sending a new thread's first message until the thread is made, asked again of each new
/// connection, and given back to the new thread's box where it is refused or the link drops for good.
#[derive(Clone, Debug)]
pub(crate) struct Start {
    pub(crate) machine: Machine,
    pub(crate) send_id: SendId,
    pub(crate) choice: StartChoice,
    /// Its project's, as it was sent, for what it runs on where its agent's choices were not yet known.
    pub(crate) defaults: Defaults,
    pub(crate) first_id: SendId,
    /// As typed, without its contexts.
    pub(crate) first: String,
    pub(crate) files: Vec<Upload>,
    pub(crate) contexts: Vec<MessageContext>,
}

impl Start {
    pub(crate) fn message(&self) -> ClientMessage {
        let StartChoice { folder, agent, worktree, alone, .. } = &self.choice;
        let first = alone.then(|| comments::sent(&self.first, &self.contexts));
        let (agent, folder, worktree) = (agent.clone(), folder.clone(), worktree.clone());
        ClientMessage::Start { agent, folder, worktree, first, send_id: self.send_id }
    }
}

struct Held {
    draft: Arc<Draft>,
    /// The start that made the thread, which names its draft's file.
    saved_as: Option<SendId>,
}

pub struct Unsent {
    drafts: HashMap<ThreadAt, Held>,
    new: Arc<Draft>,
    new_thread: Arc<NewThread>,
    kept: Vec<KeptMessage>,
    pub(crate) starting: Option<Start>,
    saved: Drafts,
    changes: u64,
}

impl Unsent {
    pub(crate) fn new(saved: Drafts) -> Self {
        let (new, new_thread) = (Arc::default(), Arc::default());
        Self { drafts: HashMap::new(), new, new_thread, kept: Vec::new(), starting: None, saved, changes: 0 }
    }

    /// How many times a draft, the new thread's choices, or the messages kept have changed, so that the app can tell
    /// whether they changed since it last showed them.
    pub fn changes(&self) -> u64 {
        self.changes
    }

    /// The draft as it stands, which no later change alters; empty for a thread no copy is held of. A change made
    /// while one is still held copies the draft, so one is read and let go rather than kept.
    pub fn draft(&self, of: DraftOf) -> Arc<Draft> {
        match of {
            DraftOf::Thread(id) => self.drafts.get(&id).map(|held| held.draft.clone()).unwrap_or_default(),
            DraftOf::New => self.new.clone(),
        }
    }

    /// Whether anything is typed or kept for the thread.
    pub fn holds(&self, id: ThreadAt) -> bool {
        self.drafts.get(&id).is_some_and(|held| !held.draft.is_empty())
    }

    pub(crate) fn read(&mut self, id: ThreadAt, saved_as: Option<SendId>) {
        if self.drafts.contains_key(&id) {
            return;
        }
        let draft = match saved_as {
            Some(saved_as) => {
                let SavedDraft { text, comments } = self.saved.read(saved_as);
                let contexts = comments.into_iter().map(MessageContext::Comment).collect();
                Draft { text, contexts, ..Draft::default() }
            }
            None => Draft::default(),
        };
        self.changes += 1;
        self.drafts.insert(id, Held { draft: Arc::new(draft), saved_as });
    }

    fn change<T>(&mut self, of: DraftOf, change: impl FnOnce(&mut Draft) -> T) -> T {
        self.changes += 1;
        match of {
            DraftOf::Thread(id) => {
                let held = self.drafts.entry(id).or_insert_with(|| Held { draft: Arc::default(), saved_as: None });
                let changed = change(Arc::make_mut(&mut held.draft));
                if let Some(saved_as) = held.saved_as {
                    // What the box held before an edit of a waiting message is the draft, rather than the edit.
                    self.saved.keep(saved_as, &held.draft.text, &comments::of(&held.draft.contexts));
                }
                changed
            }
            DraftOf::New => change(Arc::make_mut(&mut self.new)),
        }
    }

    /// Of each change to the text of a box on screen.
    pub fn type_in(&mut self, of: DraftOf, text: &str) {
        let same = self.drafts_shown(of).is_some_and(|shown| shown == text);
        if same {
            return;
        }
        self.change(of, |draft| match &mut draft.edit {
            Some(edit) => text.clone_into(&mut edit.typed),
            None => text.clone_into(&mut draft.text),
        });
    }

    fn drafts_shown(&self, of: DraftOf) -> Option<&str> {
        match of {
            DraftOf::Thread(id) => self.drafts.get(&id).map(|held| held.draft.shown()),
            DraftOf::New => Some(self.new.shown()),
        }
    }

    pub fn attach(&mut self, of: DraftOf, files: Vec<Upload>) {
        self.change(of, |draft| draft.files.extend(files));
    }

    /// The last chip shown goes, and the contexts show after the files.
    pub fn unattach(&mut self, of: DraftOf) {
        self.change(of, |draft| {
            if draft.contexts.pop().is_none() {
                draft.files.pop();
            }
        });
    }

    pub fn comment(&mut self, of: DraftOf, comment: Comment) {
        self.change(of, |draft| draft.contexts.push(MessageContext::Comment(comment)));
    }

    pub fn uncomment(&mut self, of: DraftOf, comment: &Comment) {
        self.change(of, |draft| {
            if let Some(at) = draft.contexts.iter().rposition(|pending| pending.comment() == Some(comment)) {
                draft.contexts.remove(at);
            }
        });
    }

    pub fn add_thread(&mut self, of: DraftOf, thread: ThreadId, title: String) {
        self.change(of, |draft| {
            let added = |context: &MessageContext| matches!(context, MessageContext::Thread(reference) if reference.thread == thread);
            if !draft.contexts.iter().any(added) {
                draft.contexts.push(MessageContext::Thread(ThreadReference { thread, title }));
            }
        });
    }

    /// What was in the box stays, after what is put in.
    pub fn put(&mut self, of: DraftOf, texts: Vec<String>, files: Vec<Upload>, contexts: Vec<MessageContext>) {
        self.change(of, |draft| draft.put(texts, files, contexts));
    }

    /// Empties the box of its words, files, and contexts; an edit under way stays.
    pub fn clear(&mut self, of: DraftOf) {
        self.take(of);
    }

    /// The box's words, files, and contexts, as they are sent; an edit under way stays.
    pub(crate) fn take(&mut self, of: DraftOf) -> Draft {
        self.change(of, |draft| Draft {
            text: std::mem::take(&mut draft.text),
            files: std::mem::take(&mut draft.files),
            contexts: std::mem::take(&mut draft.contexts),
            edit: None,
        })
    }

    pub(crate) fn set_edit(&mut self, id: ThreadAt, edit: Option<Edit>) -> Option<Edit> {
        self.change(DraftOf::Thread(id), |draft| std::mem::replace(&mut draft.edit, edit))
    }

    pub(crate) fn edit(&self, id: ThreadAt) -> Option<&Edit> {
        self.drafts.get(&id)?.draft.edit.as_ref()
    }

    /// What was typed for a thread the daemon no longer has, which no page can come back to.
    pub(crate) fn remove(&mut self, id: ThreadAt) -> Draft {
        self.changes += 1;
        self.drafts.remove(&id).map(|held| Arc::unwrap_or_clone(held.draft)).unwrap_or_default()
    }

    /// The choices as they stand, which no later change alters.
    pub fn new_thread(&self) -> Arc<NewThread> {
        self.new_thread.clone()
    }

    /// Whether the new thread was sent and is not yet made.
    pub fn starting(&self) -> bool {
        self.starting.is_some()
    }

    /// The page shows a new thread starting with `new`, whose box holds what it held.
    pub fn open_new(&mut self, new: NewThread) {
        self.changes += 1;
        self.new_thread = Arc::new(new);
    }

    pub(crate) fn change_new(&mut self, change: impl FnOnce(&mut NewThread)) {
        self.changes += 1;
        change(Arc::make_mut(&mut self.new_thread));
    }

    pub fn choose_model(&mut self, agent: String, selection: Selection) {
        self.change_new(|new| (new.named, new.choice) = (Some(agent), Some(selection)));
    }

    pub fn choose_mode(&mut self, mode: RuntimeMode) {
        self.change_new(|new| new.mode = Some(mode));
    }

    pub fn choose_plan(&mut self, plan: bool) {
        self.change_new(|new| new.plan = Some(plan));
    }

    pub fn choose_base(&mut self, branch: String) {
        self.change_new(|new| new.base = Some(branch));
    }

    pub fn want_worktree(&mut self, worktree: bool) {
        self.change_new(|new| new.worktree = worktree);
    }

    /// Of each change to the new worktree's branch as typed.
    pub fn name_branch(&mut self, branch: &str) {
        if self.new_thread.branch != branch {
            self.change_new(|new| branch.clone_into(&mut new.branch));
        }
    }

    /// What was typed and attached for the new thread while it started is the started thread's, and the new thread's
    /// box is empty for the next.
    pub(crate) fn carry_new(&mut self, id: ThreadAt) {
        self.changes += 1;
        let Draft { text, files, contexts, .. } = Arc::unwrap_or_clone(std::mem::take(&mut self.new));
        if !text.is_empty() || !files.is_empty() || !contexts.is_empty() {
            self.put(DraftOf::Thread(id), vec![text], files, contexts);
        }
    }

    /// A new thread's page is left before the thread started, and what was typed on it is kept.
    pub(crate) fn leave_new(&mut self, machine: Machine, on: Option<String>, agent: Option<String>) {
        self.changes += 1;
        let Draft { text, files, contexts, .. } = Arc::unwrap_or_clone(std::mem::take(&mut self.new));
        if !text.is_empty() || !files.is_empty() || !contexts.is_empty() {
            let whose = Whose::Unstarted { machine, on, folder: self.new_thread.folder.clone(), agent };
            self.keep(KeptMessage { text, files, contexts, whose });
        }
    }

    pub(crate) fn keep(&mut self, kept: KeptMessage) {
        self.changes += 1;
        self.kept.push(kept);
    }

    pub fn kept_count(&self) -> usize {
        self.kept.len()
    }

    /// Of the oldest kept.
    pub fn next_kept(&self) -> Option<Whose> {
        self.kept.first().map(|kept| kept.whose.clone())
    }

    /// The oldest kept goes into the box, saying whose it was.
    pub fn take_kept(&mut self, into: DraftOf) -> Option<Whose> {
        if self.kept.is_empty() {
            return None;
        }
        let KeptMessage { text, files, contexts, whose } = self.kept.remove(0);
        self.put(into, vec![text], files, contexts);
        Some(whose)
    }

    /// Of a thread deleted.
    pub fn forget(&mut self, saved_as: SendId) {
        self.saved.forget(saved_as);
    }

    /// What waits to be written to disk is written now.
    pub fn flush(&self) {
        self.saved.flush();
    }

    pub fn forget_machine(&mut self, machine: Machine) {
        self.changes += 1;
        self.drafts.retain(|id, _| id.machine != machine);
    }
}

pub fn above(texts: Vec<String>, typed: &str) -> String {
    texts.into_iter().chain([typed.to_owned()]).filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n")
}
