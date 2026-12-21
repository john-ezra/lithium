//! What the window shows: the page, the panes beside it, and what is said on the page. The shell alone changes it, as
//! features ask, tells the client library each time so that it follows what shows, and tells every feature through
//! [`crate::feature::Heard::Shown`]. A feature reads it with [`Showing::global`].

use gpui::{App, Global};
use lithium_client::daemons::{Page, Shown};
use lithium_client::data::{ItemId, TerminalNumber};
use lithium_client::machine::{Machine, ThreadAt};
use std::collections::HashMap;

/// What a pane beside the page shows, by which it is opened, found and closed: a pane showing the same is the same
/// pane. As the terminal interface's companions; the pane slices add the kinds they draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(dead_code, reason = "contract for the views of later slices; the first to use all of it removes this")]
pub enum PaneOf {
    /// The changes of the page's thread.
    Changes,
    Terminal(TerminalNumber),
    /// A thread delegated from the page's, to read, or a side chat of it, to write to.
    Child(ThreadAt),
    /// A new pane, which offers what it can show.
    Launcher,
    /// A pull request linked to the thread, by its number among the thread's.
    PullRequest {
        thread: ThreadAt,
        number: u64,
    },
}

#[derive(Debug)]
pub struct Showing {
    page: Page,
    panes: Vec<PaneOf>,
    /// Said under the page's bar, oldest first, until the page changes or a feature clears them.
    notes: Vec<String>,
    /// What find shows in the page's thread, at the message named.
    find: Option<(String, ItemId)>,
    /// Said of a thread that does not show, kept until it does.
    kept: HashMap<ThreadAt, Vec<String>>,
}

impl Global for Showing {}

impl Default for Showing {
    fn default() -> Self {
        Self { page: Page::New(Machine::HERE), panes: Vec::new(), notes: Vec::new(), find: None, kept: HashMap::new() }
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
        match self.page {
            Page::Thread(at) => at.machine,
            Page::New(machine) => machine,
        }
    }

    #[expect(dead_code, reason = "contract for the views of later slices; the first to use all of it removes this")]
    pub fn panes(&self) -> &[PaneOf] {
        &self.panes
    }

    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    #[expect(dead_code, reason = "contract for the views of later slices; the first to use all of it removes this")]
    pub fn find(&self) -> Option<&(String, ItemId)> {
        self.find.as_ref()
    }

    /// What the client library is to follow: the page's thread, the threads of the panes beside it, and those whose
    /// questions are being answered, which no pane shows yet.
    pub(crate) fn shown(&self) -> Shown {
        let panes = self.panes.iter().filter_map(|pane| if let PaneOf::Child(at) = pane { Some(*at) } else { None });
        Shown { page: self.page, panes: panes.collect(), answering: Vec::new() }
    }

    /// The page shows something else, and what was said on it goes, but for what was kept for its thread.
    pub(crate) fn turn_to(&mut self, page: Page, find: Option<(String, ItemId)>) {
        if self.page != page {
            self.notes = page.thread().and_then(|at| self.kept.remove(&at)).unwrap_or_default();
            self.panes.clear();
        }
        self.page = page;
        self.find = find;
    }

    pub(crate) fn note(&mut self, note: String) {
        self.notes.push(note);
    }

    pub(crate) fn clear_notes(&mut self) {
        self.notes.clear();
    }

    /// On the page where the thread shows, and else kept until it does.
    pub(crate) fn tell(&mut self, at: ThreadAt, said: String) {
        match self.page == Page::Thread(at) {
            true => self.notes.push(said),
            false => self.kept.entry(at).or_default().push(said),
        }
    }

    /// Says whether it was not open already.
    pub(crate) fn open_pane(&mut self, pane: PaneOf) -> bool {
        let new = !self.panes.contains(&pane);
        if new {
            self.panes.push(pane);
        }
        new
    }
}
