//! What the page shows, and the one way it is replaced. A new thread whose start the daemon has been sent keeps the page
//! until that start is over: answered, refused, or given up. The client library holds the new thread's choices, its
//! start, and its first message.

use crate::conversation::Conversation;
use crate::list::List;
use lithium_client::daemons::Daemons;
use lithium_client::machine::Machine;
use lithium_client::new_thread::NewThread;
use std::cell::RefCell;
use std::ops::Deref;
use std::rc::Rc;

/// What the page is to show, a new thread with the choices it starts with.
pub enum Showing {
    Thread(Rc<RefCell<Conversation>>),
    New(Box<NewThread>),
}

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

    /// Whether the page, on `on`, is of no project: its thread's project, or the new thread's folder, is the daemon's
    /// scratch folder.
    pub fn alone(&self, on: Machine, daemons: &Daemons, list: &List) -> bool {
        let offers = daemons.offers();
        match self {
            PageContents::Thread(conversation) => {
                let project = list.on(on).project(conversation.borrow().thread().project);
                project.is_some_and(|project| offers.is_scratch(on, &project.folder))
            }
            PageContents::New(_) => offers.is_scratch(on, &daemons.unsent().new_thread().folder),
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
        Some(EndedStart { then_new, leave: LeavePermit(()) })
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
    pub leave: LeavePermit,
}

#[derive(Default)]
pub struct UnstartedThread {
    stage: Stage,
}

impl UnstartedThread {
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

#[derive(Default)]
enum Stage {
    #[default]
    Typing,
    Starting {
        then_new: bool,
    },
}
