//! What the page shows, and the one way it is replaced. A new thread whose start the daemon has been sent holds its
//! first message, so it keeps the page until that start is over: answered, refused, or given up.

use crate::conversation::Conversation;
use crate::list::List;
use lithium_client::comments::{self, MessageContext};
use lithium_client::daemons::Offers;
use lithium_client::machine::Machine;
use lithium_protocol::{ClientMessage, NewWorktree, RuntimeMode, Selection, SendId, Upload};
use std::cell::RefCell;
use std::io;
use std::ops::Deref;
use std::rc::Rc;

pub enum PageContents {
    Thread(Rc<RefCell<Conversation>>),
    New(UnstartedThread),
}

impl PageContents {
    pub fn starting(&self) -> Option<&PendingStart> {
        match self {
            PageContents::New(new) => new.starting(),
            PageContents::Thread(_) => None,
        }
    }

    /// Whether the page, on `on`, is of no project: its thread's project, or the new thread's folder, is the daemon's
    /// scratch folder.
    pub fn alone(&self, on: Machine, offers: &Offers, list: &List) -> bool {
        match self {
            PageContents::Thread(conversation) => {
                let project = list.on(on).project(conversation.borrow().thread().project);
                project.is_some_and(|project| offers.is_scratch(on, &project.folder))
            }
            PageContents::New(new) => offers.is_scratch(on, &new.folder),
        }
    }
}

/// Read through [`Deref`]; changed only as its methods allow.
pub struct Page(PageContents);

/// Given only while the page may be replaced, by [`Page::leave`] and [`Page::end_start`].
pub struct LeavePermit(());

impl Page {
    pub fn new(shown: PageContents) -> Self {
        Self(shown)
    }

    /// `None` while a new thread on the page is starting.
    pub fn leave(&self) -> Option<LeavePermit> {
        self.0.starting().is_none().then_some(LeavePermit(()))
    }

    pub fn replace(&mut self, _: LeavePermit, shown: PageContents) -> PageContents {
        std::mem::replace(&mut self.0, shown)
    }

    pub fn parts(&mut self) -> PageContentsMut<'_> {
        match &mut self.0 {
            PageContents::Thread(conversation) => PageContentsMut::Thread(conversation),
            PageContents::New(new) => PageContentsMut::New(new),
        }
    }

    /// The page goes back to its box, and may be left. `None` where no new thread on it is starting.
    pub fn end_start(&mut self) -> Option<EndedStart> {
        let PageContents::New(new) = &mut self.0 else { return None };
        let Stage::Starting(starting) = std::mem::replace(&mut new.stage, Stage::Typing) else { return None };
        Some(EndedStart { starting: *starting, folder: new.folder.clone(), leave: LeavePermit(()) })
    }
}

impl Deref for Page {
    type Target = PageContents;

    fn deref(&self) -> &PageContents {
        &self.0
    }
}

/// What the page shows, open to change, though neither replaced nor its start ended but by [`Page`].
pub enum PageContentsMut<'a> {
    Thread(&'a Rc<RefCell<Conversation>>),
    New(&'a mut UnstartedThread),
}

pub struct EndedStart {
    pub starting: PendingStart,
    pub folder: String,
    pub leave: LeavePermit,
}

pub struct UnstartedThread {
    pub folder: String,
    /// Outranks every default.
    pub named: Option<String>,
    /// Ranks below the project's own default.
    pub carried: Option<Box<(String, Option<Selection>)>>,
    stage: Stage,
    pub choice: Option<Box<Selection>>,
    /// `None` until the user chooses: the mode of its machine's new threads.
    pub mode: Option<RuntimeMode>,
    pub plan: Option<bool>,
    pub base: Option<String>,
}

impl UnstartedThread {
    pub fn with(named: Option<String>, carried: Option<Box<(String, Option<Selection>)>>, folder: String) -> Self {
        let stage = Stage::Typing;
        Self { folder, named, carried, stage, choice: None, mode: None, plan: None, base: None }
    }

    pub fn named(agent: Option<String>, folder: String) -> Self {
        Self::with(agent, None, folder)
    }

    pub fn carried(agent: Option<String>, selection: Option<Selection>, folder: String) -> Self {
        Self::with(None, agent.map(|agent| Box::new((agent, selection))), folder)
    }

    pub fn starting(&self) -> Option<&PendingStart> {
        match &self.stage {
            Stage::Starting(starting) => Some(starting),
            Stage::Typing => None,
        }
    }

    pub fn start(&mut self, starting: PendingStart) {
        if let Stage::Typing = self.stage {
            self.stage = Stage::Starting(Box::new(starting));
        }
    }
}

enum Stage {
    Typing,
    Starting(Box<PendingStart>),
}

pub struct PendingStart {
    start: SendId,
    /// `None` where the daemon has yet to list its agents, which then starts it on its first.
    pub agent: Option<String>,
    /// `None` where its agent does not take the user's choice.
    pub selection: Option<Box<Selection>>,
    pub worktree: Option<NewWorktree>,
    /// As typed, without its contexts.
    pub first: String,
    pub files: Vec<Upload>,
    pub contexts: Vec<MessageContext>,
    pub first_id: SendId,
    pub then_new: bool,
    pub alone: bool,
}

impl PendingStart {
    pub fn new(
        (agent, selection): (Option<String>, Option<Selection>),
        worktree: Option<NewWorktree>,
        first: &str,
        (files, contexts): (Vec<Upload>, Vec<MessageContext>),
    ) -> io::Result<Self> {
        let (start, first_id) = (SendId::new()?, SendId::new()?);
        let selection = selection.map(Box::new);
        let first = first.to_owned();
        let then_new = false;
        Ok(Self { start, agent, selection, worktree, first, files, contexts, first_id, then_new, alone: false })
    }

    pub fn message(&self, folder: &str) -> ClientMessage {
        let (agent, folder, worktree) = (self.agent.clone(), folder.to_owned(), self.worktree.clone());
        let first = self.alone.then(|| comments::sent(&self.first, &self.contexts));
        ClientMessage::Start { agent, folder, worktree, first, send_id: self.start }
    }
}
