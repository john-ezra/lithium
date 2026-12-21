//! What the window shows: the page, the panes around its thread's own, and what is said on the page. The shell alone changes it, as
//! features ask, tells the client library each time so that it follows what shows, and tells every feature through
//! [`crate::feature::Heard::Shown`]. A feature reads it with [`Showing::global`].

use crate::daemons::Daemons;
use gpui::{App, Global};
use lithium_client::daemons::{Page, Shown};
use lithium_client::data::ItemId;
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::panes::{Arrangement, Companion, Panes};
use std::collections::HashMap;

/// What a pane beside the thread's own shows, by which it is opened, found and closed: a pane showing the same is the
/// same pane. It is the client library's [`Companion`], as the terminal interface names it and as each thread's
/// arrangement is kept for every app; [`crate::panes`] says which view draws each kind.
pub type PaneOf = Companion;

#[derive(Debug)]
pub struct Showing {
    page: Page,
    /// The arrangement of the page's thread's panes: the tree of them, which has the keys, whether it is zoomed, and
    /// the arrangement undo would restore.
    panes: Arrangement,
    /// Said under the page's bar, oldest first, until the page changes or a feature clears them.
    notes: Vec<String>,
    /// What find shows in the page's thread, at the message named.
    find: Option<(String, ItemId)>,
    /// Said of a thread that does not show, kept until it does.
    kept: HashMap<ThreadAt, Vec<String>>,
    /// Whether the user asked for the page's new thread, whose row then shows and which is put aside as the page leaves
    /// it, even holding nothing.
    asked: bool,
}

impl Global for Showing {}

impl Default for Showing {
    fn default() -> Self {
        Self {
            page: Page::New(Machine::HERE),
            panes: Arrangement::default(),
            notes: Vec::new(),
            find: None,
            kept: HashMap::new(),
            asked: false,
        }
    }
}

impl Showing {
    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    pub fn page(&self) -> Page {
        self.page
    }

    /// The machine of the page: its thread's, or the one its new thread would start on.
    pub fn machine(&self) -> Machine {
        self.page.machine()
    }

    /// Whether the page shows a new thread the user asked for.
    pub fn asked(&self) -> bool {
        self.asked && matches!(self.page, Page::New(_))
    }

    /// The page's thread's panes, as the user arranged them: which show, where, which has the keys
    /// ([`Panes::keys`]), and whether it is zoomed. Read it as a `&Panes`; it is one.
    pub fn panes(&self) -> &Arrangement {
        &self.panes
    }

    /// Whether the page shows a thread whose daemon can be reached, which can show views beside it.
    pub fn views(&self, cx: &App) -> bool {
        self.page.thread().is_some() && Daemons::global(cx).reaches(self.machine())
    }

    /// Whether the thread's changes can show beside it: it can show views, and it is in a project.
    pub fn changes(&self, cx: &App) -> bool {
        let in_project = |at| !Daemons::global(cx).snapshot().without_project(at);
        self.views(cx) && self.page.thread().is_some_and(in_project)
    }

    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    pub fn find(&self) -> Option<&(String, ItemId)> {
        self.find.as_ref()
    }

    /// What the client library is to follow: the page's thread, the threads of the panes beside it, and `answering`,
    /// those with an answer begun that no view may show.
    pub(crate) fn shown(&self, answering: Vec<ThreadAt>) -> Shown {
        let children = |pane| if let PaneOf::Child(at) = pane { Some(at) } else { None };
        let panes = self.panes.companions().into_iter().filter_map(children);
        Shown { page: self.page, panes: panes.collect(), answering }
    }

    /// The page shows something else, with its thread's panes as `panes` arranges them, and what was said on it goes,
    /// but for what was kept for its thread.
    /// With `asked`, the page turns to a new thread the user asked for.
    pub(crate) fn turn_to(&mut self, page: Page, find: Option<(String, ItemId)>, panes: Panes, asked: bool) {
        if asked || page.thread().is_some() {
            self.asked = asked;
        }
        if self.page != page {
            self.notes = page.thread().and_then(|at| self.kept.remove(&at)).unwrap_or_default();
            self.panes = Arrangement::of(panes);
        }
        self.page = page;
        self.find = find;
    }

    /// Find was shown the words it names, which it shows once, as the page turns to them.
    pub(crate) fn found(&mut self) {
        self.find = None;
    }

    pub(crate) fn note(&mut self, note: String) {
        self.notes.push(note);
    }

    /// The page's new thread is no longer one the user asked for, so its row shows only once something is typed in it.
    pub(crate) fn unask(&mut self) {
        self.asked = false;
    }

    pub(crate) fn clear_notes(&mut self) {
        self.notes.clear();
    }

    /// On the page where the thread shows on it or in a pane beside it, as its box is on screen, and else kept until the
    /// page shows it.
    pub(crate) fn tell(&mut self, at: ThreadAt, said: String) {
        match self.page == Page::Thread(at) || self.panes.companions().contains(&PaneOf::Child(at)) {
            true => self.notes.push(said),
            false => self.kept.entry(at).or_default().push(said),
        }
    }

    /// The page's panes as `change` rearranges them.
    pub(crate) fn arrange<R>(&mut self, change: impl FnOnce(&mut Arrangement) -> R) -> R {
        change(&mut self.panes)
    }
}
