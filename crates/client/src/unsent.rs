//! Input belongs to its thread for the life of this client. A pending start holds its first message until the daemon answers.

use crate::comments::{self, Comment, MessageContext, ThreadReference};
use crate::data::Thread;
use crate::listing::DraftId;
use crate::machine::{Machine, ThreadAt};
use crate::message_box::placing;
use crate::new_thread::{NewThread, Placement};
use lithium_protocol::request;
use lithium_protocol::{Defaults, ItemId, NewWorktree, RuntimeMode, Selection, SendId, ThreadId, Upload};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

mod aside;

pub use aside::{Aside, Opens, Parked, has_draft};

/// Whose box a draft is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DraftOf {
    Thread(ThreadAt),
    /// The page's, as it shows a thread not yet started.
    New,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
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
    pub fn shown(&self) -> String {
        self.edit.as_ref().map_or(&self.text, |edit| &edit.typed).clone()
    }

    /// Files attached or contexts, which go with the message as its text does.
    pub fn carries(&self) -> bool {
        !self.files.is_empty() || !self.contexts.is_empty()
    }

    /// How many of its files the markers of its text number.
    pub fn images(&self) -> usize {
        placing::images(self.files.iter().map(|file| file.media_type.as_str()))
    }

    /// How many images the markers of what the box shows number: those of the waiting message of `thread` it edits,
    /// which stay as they were sent, or else its own.
    pub fn images_named(&self, thread: Option<&Thread>) -> usize {
        let Some(edit) = &self.edit else { return self.images() };
        let edited = thread.and_then(|thread| thread.waiting.iter().find(|held| held.id == edit.message));
        edited.map_or(0, |edited| placing::images(edited.attachments.iter().map(|held| held.media_type())))
    }

    /// What was in the box stays, after what is put in. `text` is one message's, whose markers name the images among
    /// `files`; those of the box's own text follow its images to the numbers they have behind them.
    fn put(&mut self, text: String, mut files: Vec<Upload>, mut contexts: Vec<MessageContext>) {
        let put = placing::images(files.iter().map(|file| file.media_type.as_str()));
        self.text = above(vec![text], &placing::behind(&self.text, put, self.images()));
        files.append(&mut self.files);
        self.files = files;
        contexts.append(&mut self.contexts);
        self.contexts = contexts;
    }

    /// The file goes, and with an image the markers that place it in the text, as [`placing::without`] says.
    fn take_off(&mut self, index: usize) {
        if index >= self.files.len() {
            return;
        }
        let images = self.images();
        if self.files.remove(index).is_image() {
            let gone = placing::images(self.files[..index].iter().map(|file| file.media_type.as_str())) + 1;
            self.text = placing::without(&self.text, gone, images);
        }
    }
}

/// An edit of one of the thread's waiting messages.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
        self.typed != comments::split(&self.original).0 && !self.typed.trim().is_empty()
    }
}

/// Said where the message an edit was of no longer waits as its box comes back on screen, the edit's words above the draft.
pub const EDIT_IN_BOX: &str = "The message being edited no longer waits. The edit is in the box.";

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

/// What a new thread starts with, as the user sent its first message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct StartChoice {
    pub(crate) handoff: Option<ThreadId>,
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
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Start {
    /// A number of this run's own, which whoever writes a start names instead.
    #[serde(skip)]
    pub(crate) machine: Machine,
    pub(crate) send_id: SendId,
    pub(crate) choice: StartChoice,
    /// Its project's, as it was sent, for what it runs on where its agent's choices were not yet known.
    pub(crate) defaults: Defaults,
    pub(crate) first_id: SendId,
    /// As typed, without its contexts.
    pub(crate) first: String,
    #[serde(skip)]
    pub(crate) command: bool,
    pub(crate) files: Vec<Upload>,
    pub(crate) contexts: Vec<MessageContext>,
}

impl Start {
    pub(crate) fn message(&self) -> request::Start {
        let StartChoice { folder, agent, selection, worktree, alone, .. } = &self.choice;
        let first = alone.then(|| comments::sent(&self.first, &self.contexts));
        let (agent, folder, worktree) = (agent.clone(), folder.clone(), worktree.clone());
        request::Start { agent, selection: selection.clone(), folder, worktree, first, send_id: self.send_id }
    }
}

#[derive(Default)]
pub struct Unsent {
    drafts: HashMap<ThreadAt, Arc<Draft>>,
    new: Arc<Draft>,
    new_thread: Arc<NewThread>,
    aside: Arc<Aside>,
    pub(crate) starting: Option<Start>,
    reached: Reached,
    /// What was put above each box's words that its field has yet to say it shows, each by its number, oldest first.
    put: HashMap<DraftOf, Vec<(u64, String)>>,
}

/// How far what a box's field and the library tell each other has come, by which [`crate::message_box::typing::Typing`]
/// keeps the two in step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Reached {
    /// The number of the last thing the library took from a field: an edit of its text, or files it attached.
    pub(crate) typed: u64,
    /// The number of the last words the library put above those of a box.
    pub(crate) put: u64,
}

/// What a field holds as its user typed it, numbered after every edit told before it.
pub(crate) struct Typed {
    pub(crate) text: String,
    pub(crate) number: u64,
    /// The last words put above its own that the field shows.
    pub(crate) shows: u64,
}

impl Unsent {
    pub(crate) fn has_input(&self) -> bool {
        !self.new.is_empty() || self.starting() || self.threads().next().is_some() || !self.aside.parked.is_empty()
    }

    /// The draft as it stands, which no later change alters; empty for a thread no copy is held of. A change made
    /// while one is still held copies the draft, so one is read and let go rather than kept.
    pub fn draft(&self, of: DraftOf) -> Arc<Draft> {
        match of {
            DraftOf::Thread(id) => self.drafts.get(&id).cloned().unwrap_or_default(),
            DraftOf::New => self.new.clone(),
        }
    }

    /// Whether anything is typed or kept for the thread.
    pub fn holds(&self, id: ThreadAt) -> bool {
        self.drafts.get(&id).is_some_and(|held| !held.is_empty())
    }

    /// Each thread anything is typed or kept for.
    pub(crate) fn threads(&self) -> impl Iterator<Item = ThreadAt> {
        self.drafts.iter().filter(|(_, held)| !held.is_empty()).map(|(id, _)| *id)
    }

    /// In place of whatever the thread's box held.
    pub(crate) fn hold(&mut self, id: ThreadAt, draft: Draft) {
        self.drafts.insert(id, Arc::new(draft));
    }

    fn change<T>(&mut self, of: DraftOf, change: impl FnOnce(&mut Draft) -> T) -> T {
        let draft = match of {
            DraftOf::Thread(id) => self.drafts.entry(id).or_default(),
            DraftOf::New => &mut self.new,
        };
        change(Arc::make_mut(draft))
    }

    pub(crate) fn reached(&self) -> Reached {
        self.reached
    }

    /// Of each change to the text of a box whose field may be ahead of what the library tells it. Words put above the
    /// box's own that the field did not show when its user typed stay above what it holds now.
    pub(crate) fn type_ahead(&mut self, of: DraftOf, Typed { mut text, number, shows }: Typed) {
        self.reached.typed = self.reached.typed.max(number);
        if self.draft(of).edit.is_none()
            && let Some(put) = self.put.get_mut(&of)
        {
            put.retain(|(at, _)| *at > shows);
            text = above(put.iter().rev().map(|(_, put)| put.clone()).collect(), &text);
        }
        self.hold_text(of, &text);
    }

    /// Of each change to the text of a box on screen, whose field shows what the library holds.
    pub(crate) fn type_in(&mut self, of: DraftOf, text: &str) {
        self.put.remove(&of);
        self.hold_text(of, text);
    }

    fn hold_text(&mut self, of: DraftOf, text: &str) {
        let same = self.drafts_shown(of).is_some_and(|shown| shown == text);
        if same {
            return;
        }
        self.change(of, |draft| match &mut draft.edit {
            Some(edit) => text.clone_into(&mut edit.typed),
            None => text.clone_into(&mut draft.text),
        });
    }

    fn drafts_shown(&self, of: DraftOf) -> Option<String> {
        match of {
            DraftOf::Thread(id) => self.drafts.get(&id).map(|held| held.shown()),
            DraftOf::New => Some(self.new.shown()),
        }
    }

    pub(crate) fn attach(&mut self, of: DraftOf, files: Vec<Upload>) {
        self.change(of, |draft| draft.files.extend(files));
    }

    /// As [`Self::attach`], from a box whose field may be ahead of what the library tells it, numbered among that
    /// field's edits: once it is reached, the field is shown a draft that holds the files.
    pub(crate) fn attach_ahead(&mut self, of: DraftOf, files: Vec<Upload>, number: u64) {
        self.reached.typed = self.reached.typed.max(number);
        self.attach(of, files);
    }

    pub(crate) fn remove_file(&mut self, of: DraftOf, index: usize) {
        self.change(of, |draft| draft.take_off(index));
    }

    /// The last chip shown goes, and the contexts show after the files.
    pub(crate) fn unattach(&mut self, of: DraftOf) {
        self.change(of, |draft| {
            if draft.contexts.pop().is_none() {
                draft.take_off(draft.files.len().saturating_sub(1));
            }
        });
    }

    pub(crate) fn comment(&mut self, of: DraftOf, comment: Comment) {
        self.change(of, |draft| draft.contexts.push(MessageContext::Comment(comment)));
    }

    pub(crate) fn uncomment(&mut self, of: DraftOf, comment: &Comment) {
        self.change(of, |draft| {
            let same =
                |pending: &MessageContext| matches!(pending, MessageContext::Comment(pending) if pending == comment);
            if let Some(at) = draft.contexts.iter().rposition(same) {
                draft.contexts.remove(at);
            }
        });
    }

    pub(crate) fn add_thread(&mut self, of: DraftOf, thread: ThreadId, title: String) {
        self.change(of, |draft| {
            let added = |context: &MessageContext| matches!(context, MessageContext::Thread(reference) if reference.thread == thread);
            if !draft.contexts.iter().any(added) {
                draft.contexts.push(MessageContext::Thread(ThreadReference { thread, title }));
            }
        });
    }

    /// What was in the box stays, after what is put in: one message's text, with the files and contexts it went with.
    pub(crate) fn put(&mut self, of: DraftOf, text: String, files: Vec<Upload>, contexts: Vec<MessageContext>) {
        self.reached.put += 1;
        self.put.entry(of).or_default().push((self.reached.put, text.clone()));
        self.change(of, |draft| draft.put(text, files, contexts));
    }

    /// Empties the box of its words, files, and contexts; an edit under way stays.
    pub(crate) fn clear(&mut self, of: DraftOf) {
        self.take(of);
    }

    /// The box's words, files, and contexts, as they are sent; an edit under way stays.
    pub(crate) fn take(&mut self, of: DraftOf) -> Draft {
        self.put.remove(&of);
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
        self.drafts.get(&id)?.edit.as_ref()
    }

    pub(crate) fn remove(&mut self, id: ThreadAt) {
        self.drafts.remove(&id);
        self.put.remove(&DraftOf::Thread(id));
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
    pub(crate) fn open_new(&mut self, new: NewThread) {
        self.new_thread = Arc::new(new);
    }

    pub(crate) fn change_new(&mut self, change: impl FnOnce(&mut NewThread)) {
        change(Arc::make_mut(&mut self.new_thread));
    }

    pub(crate) fn choose_model(&mut self, agent: String, selection: Selection) {
        self.change_new(|new| (new.named, new.choice) = (Some(agent), Some(selection)));
    }

    pub(crate) fn choose_mode(&mut self, mode: RuntimeMode) {
        self.change_new(|new| new.mode = Some(mode));
    }

    pub(crate) fn choose_plan(&mut self, plan: bool) {
        self.change_new(|new| new.plan = Some(plan));
    }

    pub(crate) fn choose_base(&mut self, branch: String) {
        self.change_new(|new| new.base = Some(branch));
    }

    pub(crate) fn choose_placement(&mut self, placement: Placement) {
        self.change_new(|new| {
            new.worktree = placement == Placement::Worktree;
            new.isolated = placement == Placement::Isolated;
        });
    }

    /// Of each change to the new worktree's branch as typed.
    pub(crate) fn name_branch(&mut self, branch: &str) {
        if self.new_thread.branch != branch {
            self.change_new(|new| branch.clone_into(&mut new.branch));
        }
    }

    /// What was typed and attached for the new thread while it started is the started thread's, and the new thread's
    /// box is empty for the next.
    pub(crate) fn carry_new(&mut self, id: ThreadAt) {
        let Draft { text, files, contexts, .. } = Arc::unwrap_or_clone(self.replace_new(Arc::default()));
        if !text.is_empty() || !files.is_empty() || !contexts.is_empty() {
            self.put(DraftOf::Thread(id), text, files, contexts);
        }
    }

    pub(crate) fn replace_new(&mut self, draft: Arc<Draft>) -> Arc<Draft> {
        self.put.remove(&DraftOf::New);
        std::mem::replace(&mut self.new, draft)
    }

    /// The new threads put aside, which no later change alters.
    pub fn aside(&self) -> Arc<Aside> {
        self.aside.clone()
    }

    /// The page leaves its new thread, which shows on `machine`: its box empties, and it is put aside under its place
    /// as [`aside::kept`] says, with `asked` whether the user asked for it.
    pub(crate) fn leave_new(&mut self, machine: Machine, asked: bool) -> Option<DraftId> {
        // What it held is the starting thread's, which the page follows once it is made.
        if self.starting() {
            return None;
        }
        let input = self.replace_new(Arc::default());
        let new = self.new_thread.clone();
        aside::kept(&new, &input, asked).then(|| self.park(Parked { machine, new, input }))
    }

    pub(crate) fn park(&mut self, parked: Parked) -> DraftId {
        Arc::make_mut(&mut self.aside).park(parked)
    }

    pub(crate) fn take_parked(&mut self, id: DraftId) -> Option<Parked> {
        Arc::make_mut(&mut self.aside).take(id)
    }

    /// The new thread put aside becomes the page's own, with what its box held; the machine it would start on.
    pub(crate) fn take_up(&mut self, id: DraftId) -> Option<Machine> {
        let Parked { machine, new, input } = self.take_parked(id)?;
        self.new_thread = new;
        self.replace_new(input);
        Some(machine)
    }

    /// The folder of a project on `machine` was `was` and is `folder`: the new threads put aside in it stay in it.
    pub(crate) fn relocate(&mut self, machine: Machine, was: &str, folder: &str) {
        if self.aside.parked.iter().any(|(_, parked)| parked.machine == machine && parked.new.folder == was) {
            for parked in Arc::make_mut(&mut self.aside).parked_in(machine, was) {
                Arc::make_mut(&mut parked.new).folder = folder.to_owned();
            }
        }
    }

    pub(crate) fn forget_machine(&mut self, machine: Machine) {
        self.drafts.retain(|id, _| id.machine != machine);
        self.put.retain(|of, _| !matches!(of, DraftOf::Thread(id) if id.machine == machine));
        if self.aside.parked.iter().any(|(_, parked)| parked.machine == machine) {
            Arc::make_mut(&mut self.aside).forget(machine);
        }
    }
}

pub(crate) fn above(texts: Vec<String>, typed: &str) -> String {
    texts.into_iter().chain([typed.to_owned()]).filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n")
}
