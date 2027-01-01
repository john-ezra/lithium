//! What a new pane offers to show, in the order every app lists it, and how the keys choose among it.

use super::{Companion, FileId, Panes, PullRequestId};
use crate::agents::task_name;
use crate::conversation::links;
use crate::data::{Task, TerminalNumber, Thread};
use crate::keys::{Hint, Key, Press};
use crate::machine::ThreadAt;
use std::collections::HashSet;

/// One thing a new pane can show, with its name and what is said at the end of its row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub companion: Companion,
    pub name: String,
    pub aside: Aside,
}

/// Said at the end of an offer's row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aside {
    /// The letter that chooses it.
    Letter(&'static str),
    /// What kind of pane it is, where no letter chooses it.
    Kind(&'static str),
}

impl Aside {
    pub fn said(self) -> &'static str {
        match self {
            Aside::Letter(_) => "",
            Aside::Kind(kind) => kind,
        }
    }
}

/// The keys specific to this pane, including just the choices that are available here.
pub fn hints(offers: &[Offer]) -> Vec<Hint> {
    let mut hints = vec![Hint::own("esc", "close")];
    if !offers.is_empty() {
        hints.extend([Hint::own("↑↓", "move"), Hint::own("enter", "choose")]);
    }
    for offer in offers {
        if let Aside::Letter(key) = offer.aside {
            let action = match offer.companion {
                Companion::Changes => "changes",
                Companion::Browser => "browser",
                Companion::Terminal(_) => "new terminal",
                Companion::PullRequest(_) => "pull request",
                _ => continue,
            };
            hints.push(Hint::own(key, action));
        }
    }
    hints
}

/// What the offers are made from, as the app stands.
pub struct Offering<'a> {
    pub thread: &'a Thread,
    /// The panes shown, whose views are not offered again.
    pub panes: &'a Panes,
    /// Changes can open, as its command can run.
    pub changes: bool,
    /// A terminal can open, as its command can run.
    pub terminals: bool,
    /// This app can display an interactive browser for the thread.
    pub browser: bool,
    /// The number a new terminal takes, as [`super::new_terminal`] gives it.
    pub next_terminal: TerminalNumber,
    /// The name of the machine the thread is on.
    pub machine: &'a str,
    /// The thread a task of the thread's runs, where it can be reached.
    pub child_of: &'a dyn Fn(&Task) -> Option<ThreadAt>,
    /// The thread's side chats, each with its title.
    pub side_chats: Vec<(ThreadAt, &'a str)>,
    /// Text as the app shows it on one line, where it came from the user or the agent.
    pub line: &'a dyn Fn(&str) -> String,
}

/// After the views, the terminals that run hidden, the thread's pull requests in the order linked, then its children
/// newest first, as the agents dialog lists them, then its side chats. The thread's current pull request takes its
/// letter. What already shows is not offered.
pub fn offers(offering: &Offering) -> Vec<Offer> {
    let Offering { thread, panes, changes, terminals, next_terminal, machine, child_of, line, .. } = *offering;
    let mut offers = Vec::new();
    if changes {
        offers.push(Offer { companion: Companion::Changes, name: "Changes".to_owned(), aside: Aside::Letter("c") });
    }
    if offering.browser {
        offers.push(Offer { companion: Companion::Browser, name: "Browser".to_owned(), aside: Aside::Letter("b") });
    }
    if terminals {
        let companion = Companion::Terminal(next_terminal);
        offers.push(Offer { companion, name: "New terminal".to_owned(), aside: Aside::Letter("t") });
        for &number in &thread.terminals {
            let name = format!("Terminal {} · {} · {}", number.0, line(machine), line(&thread.folder));
            offers.push(Offer { companion: Companion::Terminal(number), name, aside: Aside::Kind("running") });
        }
    }
    let current = thread.current_pull_request().map(PullRequestId::of);
    for link in thread.shown_pull_requests() {
        let title = link.snapshot.as_ref().map(|snapshot| line(&snapshot.title)).unwrap_or_default();
        let name = match title.is_empty() {
            true => format!("Pull request #{}", link.number),
            false => format!("#{} {title}", link.number),
        };
        let id = PullRequestId::of(link);
        let aside = if current == Some(id) { Aside::Letter("p") } else { Aside::Kind("pull request") };
        offers.push(Offer { companion: Companion::PullRequest(id), name, aside });
    }
    for task in thread.tasks.iter().rev() {
        let Some(id) = child_of(task) else { continue };
        if !offers.iter().any(|offer| offer.companion == Companion::Child(id)) {
            let companion = Companion::Child(id);
            offers.push(Offer { companion, name: line(task_name(task)), aside: Aside::Kind("agent") });
        }
    }
    for &(id, title) in &offering.side_chats {
        offers.push(Offer { companion: Companion::Child(id), name: line(title), aside: Aside::Kind("side chat") });
    }
    offers.retain(|offer| !panes.shows(offer.companion));
    offers
}

/// The files the thread's replies name, which "Show in this pane" offers after the rest: `named` is their paths in the
/// order the replies shown name them, and the one named last comes first. Each is offered once, none a pane shows
/// already, and each is named as it lies within the thread's folder.
pub fn files(named: Vec<String>, folder: &str, panes: &Panes, line: &dyn Fn(&str) -> String) -> Vec<Offer> {
    let mut seen = HashSet::new();
    let mut offers = Vec::new();
    for path in named.into_iter().rev() {
        let companion = Companion::File(FileId::of(&path));
        if seen.insert(companion) && !panes.shows(companion) {
            offers.push(Offer { companion, name: line(links::within(folder, &path)), aside: Aside::Kind("file") });
        }
    }
    offers
}

/// What the user did in a new pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LauncherChoice {
    /// The pane is to show this.
    Chose(Companion),
    /// The pane is to close.
    Back,
}

/// The offer marked in a new pane, which Enter chooses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Launcher {
    mark: usize,
}

impl Launcher {
    /// The offer marked, among `count` offered.
    pub fn marked(&self, count: usize) -> usize {
        self.mark.min(count.saturating_sub(1))
    }

    /// The offer pointed at is marked.
    pub fn point(&mut self, at: usize) {
        self.mark = at;
    }

    /// Whether the key was the launcher's, and what it chose: Escape closes the pane, Enter chooses the offer marked, an
    /// offer's letter chooses it, and the arrows and Tab move the mark round the offers.
    pub fn pressed(&mut self, press: &Press, offered: &[Offer]) -> (bool, Option<LauncherChoice>) {
        let is = |name: &str| Key::parse(name).is_some_and(|key| press.is(key));
        self.mark = self.marked(offered.len());
        if is("escape") {
            return (true, Some(LauncherChoice::Back));
        }
        if is("enter") {
            return (true, offered.get(self.mark).map(|offer| LauncherChoice::Chose(offer.companion)));
        }
        let lettered = offered.iter().find(|offer| matches!(offer.aside, Aside::Letter(letter) if is(letter)));
        if let Some(offer) = lettered {
            return (true, Some(LauncherChoice::Chose(offer.companion)));
        }
        let count = offered.len().max(1);
        if is("down") || is("tab") {
            self.mark = (self.mark + 1) % count;
        } else if is("up") || is("shift+tab") {
            self.mark = (self.mark + count - 1) % count;
        } else {
            return (false, None);
        }
        (true, None)
    }
}
