//! What the page shows, and the one way it is replaced. A new thread whose start the daemon has been sent keeps the page
//! until that start is over: answered, refused, or given up. The client library holds the start and its first message.

use crate::conversation::Conversation;
use lithium_protocol::{RuntimeMode, Selection};
use std::cell::RefCell;
use std::ops::Deref;
use std::rc::Rc;

pub enum PageContents {
    Thread(Rc<RefCell<Conversation>>),
    New(UnstartedThread),
}

impl PageContents {
    pub fn starting(&self) -> bool {
        match self {
            PageContents::New(new) => new.starting(),
            PageContents::Thread(_) => false,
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
        (!self.0.starting()).then_some(LeavePermit(()))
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
        let Stage::Starting { then_new } = std::mem::replace(&mut new.stage, Stage::Typing) else { return None };
        Some(EndedStart { then_new, folder: new.folder.clone(), leave: LeavePermit(()) })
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
    /// Whether a new thread's page follows it.
    pub then_new: bool,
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

    pub fn starting(&self) -> bool {
        matches!(self.stage, Stage::Starting { .. })
    }

    /// `then_new` says whether a new thread's page follows it.
    pub fn start(&mut self, then_new: bool) {
        if let Stage::Typing = self.stage {
            self.stage = Stage::Starting { then_new };
        }
    }
}

enum Stage {
    Typing,
    Starting { then_new: bool },
}
