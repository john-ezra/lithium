//! The list of the daemon's threads, under each folder: where each stands, what it is about, its branch, and its
//! agent.
//!
//! The list is drawn from the daemon's summaries alone, as it last told them, and only the rows that fit are given
//! widgets, so a list of hundreds costs what a screenful does.
//!
//! A thread is deleted from the list only once the user confirms it, by a key that is never text, pressed once the
//! confirmation has been on screen, unchanged and whole, for [`ARM_AFTER`], as a request's answer keys are. A thread
//! in a worktree the daemon made is asked of first, and where no other thread works in the worktree the confirmation
//! offers a second key that deletes the worktree with it, saying what that would lose. All of a confirmation is one
//! value, made as it is asked for and dropped as it ends, however it ends, so that nothing of one acts for another, or
//! for none.

use crate::conversation::ARM_AFTER;
use crate::fit::{
    columns, cut_end, cut_start, fitted, folder_as_shown, one_line, shown_reason, wrapped, wrapped_within,
};
use nullcode_protocol::{Head, Removable, ThreadId, ThreadState, ThreadSummary, Uncommitted};
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

/// What the user chose in the list.
#[derive(Debug, PartialEq, Eq)]
pub enum Chosen {
    Open(ThreadId),
    /// A new thread on `agent`, or on the daemon's first agent, in `folder`, as the thread chosen has.
    New {
        agent: Option<String>,
        folder: String,
    },
    /// Back to the thread shown before.
    Back,
    /// The thread whose deletion is to be confirmed, which asks the daemon first what deleting it could remove of its
    /// worktree.
    Ask(ThreadId),
    /// The thread to delete, as the user has confirmed, with its worktree if `remove_worktree`.
    Delete {
        thread: ThreadId,
        remove_worktree: bool,
    },
}

pub struct List {
    pub view: View,
    title: Text,
    status: Text,
    rows: View,
    /// What the list says under its threads until the next key, such as why the daemon would not open or delete a
    /// thread. It stays while the list is hidden, to show when it next shows.
    said: Option<Said>,
    /// The deletion the user is asked to confirm, if one is.
    confirming: Option<Confirmation>,
    /// The threads whose deletion the daemon has yet to answer.
    deleting: HashMap<ThreadId, Deletion>,
    notice: Text,
    keys: Text,
    threads: HashMap<ThreadId, ThreadSummary>,
    /// Whether the daemon has listed its threads on the connection the link is on. A number held from an earlier
    /// connection may name another conversation on a daemon that came back on other state, so none is deleted by it.
    listed: bool,
    /// The thread chosen, which enter opens.
    cursor: Option<ThreadId>,
    /// The first of the list's rows shown.
    top: usize,
    home: Option<String>,
    /// The other machine the daemon runs on, if it runs on one.
    machine: Option<String>,
    theme: Theme,
}

/// A deletion sent to the daemon that has yet to be answered.
struct Deletion {
    /// The thread's title as it was when the deletion was confirmed.
    title: String,
    /// Whether it removes the thread's worktree.
    remove_worktree: bool,
}

/// What the list says under its threads, and how.
struct Said {
    text: String,
    /// Whether it says why something was not done, rather than that it was.
    refusing: bool,
}

/// A deletion of `thread` the user is asked to confirm, from the key that asks until a key ends it, or the list
/// hides, is listed again, or can no longer carry it out.
struct Confirmation {
    thread: ThreadId,
    offer: Offer,
    /// The confirmation as it shows whole, while it does.
    showing: Option<Showing>,
}

/// What a confirmation offers to delete besides the thread.
enum Offer {
    /// Nothing yet: the daemon has yet to say what deleting the thread could remove of its worktree, and until it
    /// does no key confirms.
    Asking,
    Nothing,
    /// The worktree the thread works in alone.
    Worktree(Removable),
}

/// What a confirmation shows whole, and whether it has shown so, unchanged, for [`ARM_AFTER`], which the timer
/// started as it came to show so says. Made afresh whenever what shows changes, so that the timer of what showed
/// before, which holds only a weak hold on it, reaches nothing.
struct Showing {
    lines: Vec<String>,
    armed: Rc<Cell<bool>>,
}

/// What a confirmation says of a deletion under the line that names the thread.
const DELETES: &str = "Null Code removes its record from disk, for good. The provider's own transcript of it, if it \
                       keeps one, is left alone.";

/// What the list says where the question of a deletion cannot show whole at the terminal's size, short so that it
/// fits a narrow one as well as it can, and of the past, so that it stays true once the terminal grows.
const TOO_SMALL: &str = "Not deleted, as the terminal was too small to ask.";

/// What the list says of a deletion the link dropped before the daemon answered it, which the daemon may have carried
/// out.
const DELETE_DROPPED: &str = "The link to the daemon dropped before it answered the deletion, which it may have carried \
                              out: the list shows whether the thread is still there once the link is back.";

/// The keys while a deletion asks to be confirmed, once the confirming keys act, but for the last, which acts at once;
/// and the same where the confirmation offers the thread's worktree.
const CONFIRM_KEYS: &[&str] = &["ctrl+y delete", "any other key keeps it"];
const WORKTREE_KEYS: &[&str] = &["ctrl+y delete", "ctrl+w delete with worktree", "any other key keeps it"];

/// A row of the list: a folder, above its threads, or a thread.
enum Row<'a> {
    Folder(&'a str),
    Thread(&'a ThreadSummary),
}

/// The columns a thread's state takes, its longest word and a gap.
const STATE_COLUMNS: usize = 9;

/// The fewest columns a title is cut to before the branch or the agent's name gives way to it.
const TITLE_LEAST: usize = 12;

/// The keys that work in the list, the most important first.
const KEYS: &[&str] = &["enter open", "n new thread", "esc back", "d delete", "↑↓ choose", "ctrl+c quit"];

/// The word for `state`, as the list and a thread's bar both show it, and its color.
pub fn state_word(state: ThreadState, theme: &Theme) -> (&'static str, Color) {
    match state {
        ThreadState::Idle => ("idle", theme.muted),
        ThreadState::Working => ("working", theme.foreground),
        ThreadState::Asking => ("asking", theme.warning),
        ThreadState::Failed => ("failed", theme.error),
    }
}

/// Where a thread's folder stands in Git, as the list and a thread's bar both name it: its branch, or the commit it is
/// at off every branch, after `worktree` for a worktree the daemon made, which is named even once Git can say nothing
/// of it; and nothing for a folder in no repository.
pub fn branch_shown(app: &App, head: Option<&Head>, worktree: bool) -> String {
    let at = match head {
        Some(Head::Branch(at) | Head::Detached(at)) => one_line(app, at),
        None => String::new(),
    };
    match (worktree, at.is_empty()) {
        (true, true) => "worktree".to_owned(),
        (true, false) => format!("worktree {at}"),
        (false, _) => at,
    }
}

impl List {
    /// An empty list, hidden, which shows folders in `home`, the home directory, from a `~`, and names the `machine` the
    /// daemon runs on, if it is another than this one.
    pub fn new(app: &App, home: Option<String>, machine: Option<String>) -> Self {
        let theme = app.theme();
        // Each line of the list is one row, cut to fit rather than wrapped, so that it takes the one row counted for
        // it, and the thread chosen is always one drawn.
        let title = Text::new(app, "").fg(theme.highlight_fg).bold().wrap(WrapMode::None);
        let status = Text::new(app, "").fg(theme.highlight_fg).wrap(WrapMode::None);
        let bar = View::new(app)
            .row()
            .justify(Justify::SpaceBetween)
            .padding_x(1)
            .bg(theme.highlight_bg)
            .child(&title)
            .child(&status);
        let rows = View::new(app).column().grow(1.0).overflow(Overflow::Hidden);
        let notice = Text::new(app, "").fg(theme.error).padding_x(1).wrap(WrapMode::None).visible(false);
        let keys = Text::new(app, "").fg(theme.muted).wrap(WrapMode::None);
        let view = View::new(app).column().grow(1.0).child(&bar).child(&rows).child(&notice).child(&keys);
        view.visible(false);
        let (threads, deleting) = (HashMap::new(), HashMap::new());
        let (said, confirming, listed) = (None, None, false);
        Self {
            view,
            title,
            status,
            rows,
            said,
            confirming,
            deleting,
            notice,
            keys,
            threads,
            listed,
            cursor: None,
            top: 0,
            home,
            machine,
            theme,
        }
    }

    /// Replaces every summary with `threads`, as the daemon lists them on the connection the link is on. A
    /// confirmation asked of the list as it stood before ends unconfirmed.
    pub fn replace(&mut self, threads: Vec<ThreadSummary>) {
        self.threads = threads.into_iter().map(|thread| (thread.id, thread)).collect();
        self.listed = true;
        if self.confirming.take().is_some() {
            self.tell("Not deleted, as the daemon listed its threads again as it was asked: d asks again.".to_owned());
        }
    }

    /// Takes it that the connection the threads were listed on has ended, so that until the next lists them their
    /// numbers may name other conversations, and no deletion sent on it will be answered: the list says so, and the
    /// next list shows whether each was carried out.
    pub fn unlist(&mut self) {
        self.listed = false;
        if !self.deleting.is_empty() {
            self.deleting.clear();
            self.tell(DELETE_DROPPED.to_owned());
        }
    }

    /// Takes `thread`'s summary in place of any the list holds.
    pub fn update(&mut self, thread: ThreadSummary) {
        self.threads.insert(thread.id, thread);
    }

    /// Drops the thread `id`, which has been deleted, choosing the thread after it in its place if it was chosen, or
    /// else the one before.
    pub fn remove(&mut self, id: ThreadId) {
        if self.cursor == Some(id) {
            let order = self.order();
            let at = order.iter().position(|thread| *thread == id);
            let next = at.and_then(|at| order.get(at + 1).or_else(|| order.get(at.checked_sub(1)?)));
            self.cursor = next.copied();
        }
        self.threads.remove(&id);
    }

    /// How many of the list's rows but `besides` ask the user's permission, a thread or one under it, but for
    /// `besides` itself.
    pub fn asking_besides(&self, besides: Option<ThreadId>) -> usize {
        let rows = rows(&self.threads);
        let asks = |row: &&Row| matches!(row, Row::Thread(thread) if Some(thread.id) != besides && self.asks(thread.id, besides));
        rows.iter().filter(asks).count()
    }

    /// The summary of the thread `id`, row or not, as the daemon last told it.
    pub fn summary(&self, id: ThreadId) -> Option<&ThreadSummary> {
        self.threads.get(&id)
    }

    /// The threads a task of `id` was delegated to.
    fn children(&self, id: ThreadId) -> impl Iterator<Item = &ThreadSummary> {
        self.threads.values().filter(move |thread| thread.parent == Some(id))
    }

    /// Whether the thread `id`, unless it is `besides`, or one under it, a task of it or of one under it was
    /// delegated to, asks the user's permission, so that its row asks for them.
    fn asks(&self, id: ThreadId, besides: Option<ThreadId>) -> bool {
        let own =
            Some(id) != besides && self.threads.get(&id).is_some_and(|thread| thread.state == ThreadState::Asking);
        own || self.children(id).any(|child| self.asks(child.id, besides))
    }

    /// How many threads a task of `id` was delegated to still run.
    fn running_children(&self, id: ThreadId) -> usize {
        let runs = |child: &&ThreadSummary| matches!(child.state, ThreadState::Working | ThreadState::Asking);
        self.children(id).filter(runs).count()
    }

    /// The row the thread `id` shows in: its own, or, for one a task was delegated to, its parent's.
    fn row_of(&self, id: ThreadId) -> ThreadId {
        match self.threads.get(&id).and_then(|thread| thread.parent).filter(|parent| self.threads.contains_key(parent))
        {
            Some(parent) => self.row_of(parent),
            None => id,
        }
    }

    /// Shows the list in place of whatever shows, choosing the first thread that asks, but `shown`, the thread the
    /// screen shows; else `shown`; else the thread chosen before; and draws it as [`Self::draw`] does.
    pub fn show(&mut self, app: &App, shown: Option<ThreadId>, down: Option<&str>) {
        self.choose_for(shown);
        self.view.visible(true);
        self.draw(app, down);
    }

    /// Hides the list, which ends a confirmation it asks.
    pub fn hide(&mut self) {
        self.view.visible(false);
        self.confirming = None;
    }

    /// Takes the daemon's word on what deleting `thread` could remove of its worktree, `removable`, for the
    /// confirmation that asked it, if it still asks.
    pub fn offered(&mut self, thread: ThreadId, removable: Option<Removable>) {
        if let Some(confirming) = self.confirming.as_mut().filter(|confirming| confirming.thread == thread)
            && matches!(confirming.offer, Offer::Asking)
        {
            confirming.offer = removable.map_or(Offer::Nothing, Offer::Worktree);
        }
    }

    /// Takes it that the deletion of `thread`, with its worktree if `remove_worktree`, has been sent to the daemon,
    /// which has yet to answer it.
    pub fn deleting(&mut self, thread: ThreadId, remove_worktree: bool) {
        let title = self.threads.get(&thread).map(|thread| thread.title.clone()).unwrap_or_default();
        self.deleting.insert(thread, Deletion { title, remove_worktree });
    }

    /// Takes it that the daemon has carried out the deletion of `thread`, which the list then says, taking the
    /// thread out if it has yet to, and, of a deletion with its worktree, whether the worktree went, which
    /// `not_removed` says why not.
    pub fn deleted(&mut self, app: &App, thread: ThreadId, not_removed: Option<&str>) {
        let Some(Deletion { title, remove_worktree, .. }) = self.deleting.remove(&thread) else { return };
        self.remove(thread);
        let named = named(app, &title);
        let what = if remove_worktree && not_removed.is_none() { format!("{named} and its worktree") } else { named };
        let mut said = format!("Deleted {what}.");
        if let Some(why) = not_removed {
            said += &format!(" Its worktree was not removed: {}.", shown_reason(app, why));
        }
        self.said = Some(Said { text: said, refusing: not_removed.is_some() });
    }

    /// Ends the confirmation asked, as one whose question could not reach the daemon.
    pub fn unasked(&mut self) {
        self.confirming = None;
        self.tell("Not deleted, as the daemon could not be reached.".to_owned());
    }

    /// Takes it that the deletion of `thread` was not carried out, and that whatever stopped it says why.
    pub fn not_deleted(&mut self, thread: ThreadId) {
        self.deleting.remove(&thread);
    }

    /// Chooses the first thread that asks, but `shown`, the thread the screen shows; else `shown`; else the thread
    /// chosen before.
    fn choose_for(&mut self, shown: Option<ThreadId>) {
        let rows = rows(&self.threads);
        let threads = rows.iter().filter_map(|row| match row {
            Row::Thread(thread) => Some(*thread),
            Row::Folder(_) => None,
        });
        let shown = shown.filter(|shown| self.threads.contains_key(shown)).map(|shown| self.row_of(shown));
        let asking = threads.clone().find(|thread| Some(thread.id) != shown && self.asks(thread.id, None));
        let chosen = asking.map(|thread| thread.id).or(shown);
        let chosen = chosen.or(self.cursor.filter(|cursor| self.threads.contains_key(cursor)));
        self.cursor = chosen.or(threads.map(|thread| thread.id).next());
    }

    /// Says, until the next key, why the daemon would not open the thread chosen: `reason`, from outside, as
    /// [`shown_reason`] shows it, so that nothing in it reaches past it.
    pub fn refuse(&mut self, app: &App, reason: &str) {
        self.tell(format!("Cannot open it: {}", shown_reason(app, reason)));
    }

    /// Says `said`, why something was not done, under the threads, until the next key.
    pub fn tell(&mut self, said: String) {
        self.said = Some(Said { text: said, refusing: true });
    }

    /// Acts on `key`, and says what the user chose by it, if anything. `here` is the folder and agent of the thread
    /// the screen shows, for a new thread when the list has none to take them from.
    pub fn key(&mut self, app: &App, key: &KeyEvent, here: (&str, Option<&str>)) -> Option<Chosen> {
        let room = self.room(app);
        if self.confirming.is_some() {
            return self.confirm(key);
        }
        self.said = None;
        let page = isize::try_from(room).unwrap_or(1).max(1);
        let moved = match () {
            () if key.matches("up") => Some(-1),
            () if key.matches("down") => Some(1),
            () if key.matches("pageup") => Some(-page),
            () if key.matches("pagedown") => Some(page),
            () => None,
        };
        if let Some(by) = moved {
            self.step(by);
            return None;
        }
        // Where no thread fits none is drawn, so none is chosen.
        let chosen = self.cursor.filter(|_| room > 0).and_then(|cursor| self.threads.get(&cursor));
        if key.matches("enter") {
            return chosen.map(|thread| Chosen::Open(thread.id));
        }
        if key.matches("n") {
            let (folder, agent) = chosen.map_or(here, |thread| (&thread.folder, Some(&thread.agent)));
            return Some(Chosen::New { agent: agent.map(str::to_owned), folder: folder.to_owned() });
        }
        if key.matches("escape") || key.matches("ctrl+t") {
            return Some(Chosen::Back);
        }
        if key.matches("d")
            && let Some(thread) = chosen
        {
            let offer = if thread.worktree { Offer::Asking } else { Offer::Nothing };
            let confirmation = Confirmation { thread: thread.id, offer, showing: None };
            if self.deleting.contains_key(&thread.id) {
                self.tell("It is being deleted already: the daemon has yet to answer.".to_owned());
            } else if self.whole(app, &confirmation).is_none() {
                self.tell(TOO_SMALL.to_owned());
            } else {
                let asks = matches!(confirmation.offer, Offer::Asking).then_some(Chosen::Ask(thread.id));
                self.confirming = Some(confirmation);
                return asks;
            }
        }
        None
    }

    /// Acts on `key` while a deletion asks to be confirmed. Ctrl+Y, which is never text, confirms it, and Ctrl+W, where
    /// the confirmation offers the thread's worktree, confirms it with the worktree, once it has been on screen whole,
    /// unchanged, for [`ARM_AFTER`]. Any other key keeps the thread, and does nothing else, as does either pressed
    /// before then, so that one held down from then finds nothing to confirm. A key held down, where the terminal says
    /// so, is pressed once.
    fn confirm(&mut self, key: &KeyEvent) -> Option<Chosen> {
        if key.kind == KeyEventKind::Repeat {
            return None;
        }
        let confirmation = self.confirming.take()?;
        let armed = confirmation.showing.is_some_and(|showing| showing.armed.get());
        let (named, remove_worktree) = match confirmation.offer {
            _ if key.matches("ctrl+y") => ("ctrl+y", false),
            Offer::Worktree(_) if key.matches("ctrl+w") => ("ctrl+w", true),
            _ => return None,
        };
        if armed {
            return Some(Chosen::Delete { thread: confirmation.thread, remove_worktree });
        }
        let early =
            format!("Kept: {named} deletes only once the question has shown for half a second, and names itself then.");
        self.said = Some(Said { text: early, refusing: false });
        None
    }

    /// Has the confirming key act once `showing` has shown for [`ARM_AFTER`], if it is still what shows, and the keys
    /// then say so.
    fn arm(&self, app: &App, showing: &Showing, named: &'static [&'static str]) {
        let (armed, keys): (Weak<Cell<bool>>, Text) = (Rc::downgrade(&showing.armed), self.keys.clone());
        app.set_timeout(ARM_AFTER, move |cx| {
            if let Some(armed) = armed.upgrade() {
                armed.set(true);
                keys.set_text(fitted(cx.app(), named, usize::from(cx.app().size().0)));
            }
        });
    }

    /// The list's threads, in the order of its rows.
    fn order(&self) -> Vec<ThreadId> {
        let rows = rows(&self.threads);
        rows.iter()
            .filter_map(|row| match row {
                Row::Thread(thread) => Some(thread.id),
                Row::Folder(_) => None,
            })
            .collect()
    }

    /// Moves the cursor `by` threads, down for more, and no further than the first or the last.
    fn step(&mut self, by: isize) {
        let threads = self.order();
        let Some(last) = threads.len().checked_sub(1) else { return };
        let at = self.cursor.and_then(|cursor| threads.iter().position(|id| *id == cursor)).unwrap_or(0);
        self.cursor = Some(threads[at.saturating_add_signed(by).min(last)]);
    }

    /// How many rows of the list's threads fit: all the page's but the bar's, the keys', and the notice's, and none
    /// on a page too narrow to mark the thread chosen.
    fn room(&self, app: &App) -> usize {
        let (width, height) = app.size();
        if width < 3 {
            return 0;
        }
        usize::from(height).saturating_sub(2 + self.notice_rows(app))
    }

    /// The rows the notice takes, a refusal or a confirmation: as many as it needs, of all but the bar's and the
    /// keys'.
    fn notice_rows(&self, app: &App) -> usize {
        let (width, height) = app.size();
        let lines = match (&self.confirming, &self.said) {
            (Some(confirming), _) => self.confirmation(app, confirming).map_or(0, |lines| lines.len()),
            (None, Some(said)) => wrapped(app, &said.text, inside(width)).len(),
            (None, None) => 0,
        };
        lines.min(usize::from(height).saturating_sub(2))
    }

    /// What `confirming` says, whole, at the page's width: the thread it deletes, by its title, what is and is not
    /// removed, and the worktree it offers to remove besides, with what removing that would lose. None where too
    /// little of the title fits to tell it by.
    fn confirmation(&self, app: &App, confirming: &Confirmation) -> Option<Vec<String>> {
        let inside = inside(app.size().0);
        let title = one_line(app, &self.threads.get(&confirming.thread)?.title);
        let naming = match title.as_str() {
            "" => "Delete this new thread?".to_owned(),
            title => {
                // The quotation marks and the question mark around it.
                let room = inside.saturating_sub(columns(app, "Delete “”?"));
                if room < columns(app, title).min(TITLE_LEAST) {
                    return None;
                }
                format!("Delete “{}”?", cut_end(app, title, room))
            }
        };
        if columns(app, &naming) > inside {
            return None;
        }
        let mut lines = [vec![naming], wrapped(app, DELETES, inside)].concat();
        let running = match self.running_children(confirming.thread) {
            0 => None,
            1 => Some(
                "Its running delegated task runs on, as a thread of its own, and its result is dropped.".to_owned(),
            ),
            count => Some(format!(
                "Its {count} running delegated tasks run on, as threads of their own, and their results are dropped."
            )),
        };
        lines.extend(running.iter().flat_map(|running| wrapped(app, running, inside)));
        if let Offer::Worktree(Removable { folder, uncommitted }) = &confirming.offer {
            // Named as T3 Code names it, by its last folder, which is its branch's name unless that was taken.
            let name = one_line(app, folder.rsplit('/').next().unwrap_or(folder));
            let offer = format!(
                "It is the only thread in its worktree, {name}, which ctrl+w removes with it. Its branch stays either way."
            );
            lines.extend(wrapped(app, &offer, inside));
            if let Some(losing) = losing(*uncommitted) {
                lines.extend(wrapped(app, &losing, inside));
            }
        }
        Some(lines)
    }

    /// `confirming` as it shows whole at the page's size, every line of it between the bar and the keys, with each
    /// confirming key named under it; or None where it cannot.
    fn whole(&self, app: &App, confirming: &Confirmation) -> Option<Vec<String>> {
        let (width, height) = app.size();
        let keys = confirm_keys(&confirming.offer);
        let shown = fitted(app, keys, usize::from(width));
        let named = keys[..keys.len() - 1].iter().all(|key| shown.contains(key));
        self.confirmation(app, confirming).filter(|lines| named && lines.len() + 2 <= usize::from(height))
    }

    /// Draws the list as it stands, from the row that keeps the cursor in view, with the word for the link to the
    /// daemon while it is `down`.
    pub fn draw(&mut self, app: &App, down: Option<&str>) {
        if self.cursor.is_none_or(|cursor| !self.threads.contains_key(&cursor)) {
            self.cursor = None;
            self.step(0);
        }
        self.draw_notice(app, down.is_some());
        let (width, theme) = (app.size().0, &self.theme);
        let inside = inside(width);
        let asking = self.asking_besides(None);
        let status = match (down, asking) {
            (Some(down), _) => down.to_owned(),
            (None, 0) => String::new(),
            (None, asking) => format!("{asking} asking"),
        };
        let title = match &self.machine {
            Some(machine) => format!("Threads on {}", one_line(app, machine)),
            None => "Threads".to_owned(),
        };
        let title = cut_end(app, &title, inside);
        // The status shows whole, a column clear of the title, or not at all.
        let fits = columns(app, &title) + 1 + columns(app, &status) <= inside;
        self.status.set_text(if fits { status } else { String::new() });
        self.title.set_text(title);
        let room = self.room(app);
        let rows = rows(&self.threads);
        let at = rows.iter().position(|row| matches!(row, Row::Thread(thread) if Some(thread.id) == self.cursor));
        if let Some(at) = at {
            // A folder directly above the thread chosen comes into view with it.
            let from = if at > 0 && matches!(rows[at - 1], Row::Folder(_)) { at - 1 } else { at };
            self.top = self.top.min(from).max((at + 1).saturating_sub(room));
        }
        self.top = self.top.min(rows.len().saturating_sub(room));
        self.rows.clear();
        for row in rows.iter().skip(self.top).take(room) {
            let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
            match row {
                Row::Folder(folder) => {
                    let folder = cut_start(app, &one_line(app, &folder_as_shown(folder, self.home.as_deref())), inside);
                    view.add(&Text::new(app, folder).fg(theme.muted).wrap(WrapMode::None));
                }
                Row::Thread(thread) => {
                    let chosen = Some(thread.id) == self.cursor;
                    if chosen {
                        view.bg(theme.surface);
                    }
                    let (word, color) = match self.deleting.contains_key(&thread.id) {
                        true => ("deleting", theme.muted),
                        false if self.asks(thread.id, None) => state_word(ThreadState::Asking, theme),
                        false => state_word(thread.state, theme),
                    };
                    let mut room = inside.saturating_sub(2 + STATE_COLUMNS);
                    let (title, agent_name) = (one_line(app, &thread.title), one_line(app, &thread.agent));
                    // Each shows whole beside the least of the title, or not at all, and the agent only where the
                    // branch does, which it gives way to.
                    let mut shows = |name: &str| {
                        let wants = 2 + columns(app, name);
                        let shows = room >= TITLE_LEAST + wants;
                        if shows {
                            room -= wants;
                        }
                        shows
                    };
                    let running = match self.running_children(thread.id) {
                        0 => String::new(),
                        count => format!("{count} running"),
                    };
                    let shows_running = !running.is_empty() && shows(&running);
                    let branch = branch_shown(app, thread.head.as_ref(), thread.worktree);
                    let shows_branch = branch.is_empty() || shows(&branch);
                    let shows_agent = shows_branch && shows(&agent_name);
                    let title: Span<'static> = match title.as_str() {
                        "" => cut_end(app, "new thread", room).fg(theme.muted),
                        title => cut_end(app, title, room).into(),
                    };
                    // The mark keeps its columns, however narrow the row, so that a thread chosen is seen to be.
                    let mark = Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None);
                    view.add(&mark);
                    view.add(&Text::new(app, word).fg(color).width(STATE_COLUMNS as u16).wrap(WrapMode::None));
                    view.add(&Text::new(app, vec![title]).grow(1.0).wrap(WrapMode::None));
                    if shows_running {
                        view.add(&Text::new(app, format!("  {running}")).fg(theme.muted).wrap(WrapMode::None));
                    }
                    if shows_branch && !branch.is_empty() {
                        view.add(&Text::new(app, format!("  {branch}")).fg(theme.muted).wrap(WrapMode::None));
                    }
                    if shows_agent {
                        let name = format!("  {agent_name}");
                        view.add(&Text::new(app, name).fg(theme.muted).wrap(WrapMode::None));
                    }
                }
            }
            self.rows.add(&view);
        }
    }

    /// Draws the notice, what the list says or the confirmation of a deletion, and the keys under it. A confirmation
    /// whose showing has changed, or begun, shows anew, its key acting after [`ARM_AFTER`] again. One the thread is
    /// gone from, that cannot reach the daemon, whose thread the daemon has yet to list on the connection the link is
    /// on, or that no longer shows whole, ends saying why.
    fn draw_notice(&mut self, app: &App, down: bool) {
        let width = app.size().0;
        let ended = match &self.confirming {
            Some(_) if down => Some("Not deleted, as the daemon could not be reached."),
            Some(_) if !self.listed => Some("Not deleted, as the daemon had yet to list its threads again."),
            Some(confirming) if !self.threads.contains_key(&confirming.thread) => Some("That thread has been deleted."),
            Some(confirming) if self.whole(app, confirming).is_none() => Some(TOO_SMALL),
            _ => None,
        };
        if let Some(ended) = ended {
            self.confirming = None;
            self.tell(ended.to_owned());
        }
        let whole = self.confirming.as_ref().and_then(|confirming| self.whole(app, confirming));
        let Some(lines) = whole else {
            let (said, refusing) = self.said.as_ref().map_or(("", true), |said| (said.text.as_str(), said.refusing));
            let said = wrapped_within(app, said, inside(width), self.notice_rows(app));
            self.notice.fg(if refusing { self.theme.error } else { self.theme.muted }).visible(!said.is_empty());
            self.notice.set_text(said.join("\n"));
            self.keys.set_text(fitted(app, KEYS, usize::from(width)));
            return;
        };
        self.notice.fg(self.theme.warning).visible(true);
        self.notice.set_text(lines.join("\n"));
        let confirming = self.confirming.as_mut().expect("a confirmation is asked");
        let named = confirm_keys(&confirming.offer);
        let keys = fitted(app, named, usize::from(width));
        if matches!(confirming.offer, Offer::Asking) {
            confirming.showing = None;
        } else if confirming.showing.as_ref().map(|showing| &showing.lines) != Some(&lines) {
            let showing = Showing { lines, armed: Rc::default() };
            self.arm(app, &showing, named);
            self.confirming.as_mut().expect("a confirmation is asked").showing = Some(showing);
        }
        let armed = self.confirming.as_ref().and_then(|confirming| confirming.showing.as_ref());
        let armed = armed.is_some_and(|showing| showing.armed.get());
        // Until the key acts its row is kept, so that nothing moves as it comes.
        self.keys.set_text(if armed { keys } else { " ".to_owned() });
    }
}

/// The keys that act while `offer` is asked to be confirmed.
fn confirm_keys(offer: &Offer) -> &'static [&'static str] {
    match offer {
        Offer::Worktree(_) => WORKTREE_KEYS,
        Offer::Asking | Offer::Nothing => CONFIRM_KEYS,
    }
}

/// What removing a worktree that holds `uncommitted` would lose, in words, or `None` where it would lose nothing.
fn losing(uncommitted: Option<Uncommitted>) -> Option<String> {
    let Some(Uncommitted { changed, untracked }) = uncommitted else {
        return Some("Git could not say what removing it would lose.".to_owned());
    };
    let counted = |count: u64, one: &str, many: &str| match count {
        0 => None,
        1 => Some(format!("1 {one}")),
        count => Some(format!("{count} {many}")),
    };
    let lost: Vec<String> = [
        counted(changed, "uncommitted change", "uncommitted changes"),
        counted(untracked, "untracked file", "untracked files"),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!lost.is_empty()).then(|| format!("Removing it loses {}.", lost.join(" and ")))
}

/// A thread, by its title `title` on one line, as what the list says of its deletion names it.
fn named(app: &App, title: &str) -> String {
    match one_line(app, title).as_str() {
        "" => "the new thread".to_owned(),
        title => format!("“{title}”"),
    }
}

/// The columns inside the page's margins, of `width`.
fn inside(width: u16) -> usize {
    usize::from(width).saturating_sub(2)
}

/// The rows of a list of `threads`: each folder, in the order of its path, above its threads, newest first.
fn rows(threads: &HashMap<ThreadId, ThreadSummary>) -> Vec<Row<'_>> {
    // A child thread shows under its parent, not in a row of its own, while its parent is there.
    let shown = |thread: &&ThreadSummary| !thread.parent.is_some_and(|parent| threads.contains_key(&parent));
    let mut threads: Vec<&ThreadSummary> = threads.values().filter(shown).collect();
    threads.sort_unstable_by(|one, other| one.folder.cmp(&other.folder).then(other.id.0.cmp(&one.id.0)));
    let mut rows = Vec::with_capacity(threads.len() * 2);
    let mut folder = None;
    for thread in threads {
        if folder != Some(&thread.folder) {
            folder = Some(&thread.folder);
            rows.push(Row::Folder(&thread.folder));
        }
        rows.push(Row::Thread(thread));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::rows;
    use crate::testing::*;
    use nullcode_protocol::{ClientMessage, DaemonMessage, Removable, Uncommitted};
    use opentui::testing::TestApp;
    use std::cell::RefCell;
    use std::time::Duration;

    /// The list shows each folder, from home as `~`, above its threads, newest first, each with where it stands, what
    /// it is about, and its agent; and it follows each change the daemon tells, as it comes.
    #[test]
    fn the_list_shows_each_folder_above_its_threads_and_follows_each_change_as_it_comes() {
        let (app, _) = listing(80, 24, threads());
        app.press("ctrl+t");
        let listed_first = settled(&app);
        app.proxy().send(listed(summary(2, PROJECT, "Fix the flaky test", ThreadState::Idle))).unwrap();
        app.proxy().send(listed(summary(5, "/srv/site", "Plan the release", ThreadState::Asking))).unwrap();
        let changed = settled(&app);

        let expected = [
            "Threads 1 asking",
            "~/project",
            "› asking Write the notes test",
            "working Fix the flaky test test",
            "idle Earlier question test",
            "/srv/site",
            "failed Deploy the site test",
            "enter open · n new thread · esc back · d delete · ↑↓ choose · ctrl+c quit",
        ];
        assert_eq!(rows(&listed_first), expected, "{listed_first}");
        let expected = [
            "Threads 2 asking",
            "~/project",
            "› asking Write the notes test",
            "idle Fix the flaky test test",
            "idle Earlier question test",
            "/srv/site",
            "asking Plan the release test",
            "failed Deploy the site test",
        ];
        assert_eq!(rows(&changed)[..8], expected, "{changed}");
    }

    const CONFIRM: &str = "ctrl+y delete · any other key keeps it";

    /// The list at `width` by `height`, of [`threads`], shown, with the deletion of the thread chosen, "Write the
    /// notes", asked to be confirmed.
    fn confirming(width: u16, height: u16) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = listing(width, height, threads());
        app.press("ctrl+t");
        app.press("d");
        (app, sent)
    }

    fn deletes(sent: &RefCell<Vec<ClientMessage>>) -> Vec<u64> {
        let sent = sent.borrow();
        sent.iter()
            .filter_map(|message| match message {
                ClientMessage::Delete { thread, .. } => Some(thread.0),
                _ => None,
            })
            .collect()
    }

    /// D asks to confirm the deletion of the thread chosen, naming it, and saying there what is removed and that the
    /// provider's own transcript is left alone. Only ctrl+y, which is never text, confirms it, and only once the
    /// confirmation has been on screen for half a second; until then the keys are not named.
    #[test]
    fn a_thread_is_deleted_only_by_ctrl_y_once_its_confirmation_has_shown_for_half_a_second() {
        let (app, sent) = confirming(80, 24);
        let asked = settled(&app);
        app.advance(ARM_AFTER - Duration::from_millis(1));
        let sent_early = deletes(&sent);
        let early = settled(&app);
        app.advance(Duration::from_millis(1));
        let armed = settled(&app);
        app.press("ctrl+y");
        let after = settled(&app);

        let named = [
            "Delete “Write the notes”?",
            "Null Code removes its record from disk, for good. The provider's own",
            "transcript of it, if it keeps one, is left alone.",
        ];
        assert_eq!(rows(&asked)[rows(&asked).len() - 3..], named, "{asked}");
        assert!(asked.contains("› asking   Write the notes"), "the thread is not shown chosen:\n{asked}");
        assert!(!asked.contains("ctrl+y"), "the key is named before it acts:\n{asked}");
        assert!(sent_early.is_empty(), "deleted before the confirmation had shown for half a second");
        assert!(!early.contains("ctrl+y"), "the key is named before its moment:\n{early}");
        assert_eq!(rows(&armed).last().unwrap(), CONFIRM, "{armed}");
        assert_eq!(deletes(&sent), [4]);
        assert!(!after.contains("Delete “"), "the confirmation stays:\n{after}");
    }

    /// Every key but ctrl+y keeps the thread, enter, a letter, and esc among them, and does nothing else: no thread
    /// opens, the list stays, and the cursor stays where it was. A key held down, repeated, is pressed once.
    #[test]
    fn any_key_but_ctrl_y_keeps_the_thread_and_does_nothing_else() {
        let ctrl_y = KeyEvent::from_shortcut("ctrl+y").unwrap();
        let d = KeyEvent::from_shortcut("d").unwrap();
        for key in ["enter", "y", "escape", "down", "n"] {
            let (app, sent) = confirming(80, 24);
            app.advance(ARM_AFTER);
            app.key(KeyEvent { kind: KeyEventKind::Repeat, ..d });
            let held = settled(&app);
            app.press(key);
            let kept = settled(&app);
            app.key(KeyEvent { kind: KeyEventKind::Repeat, ..ctrl_y });
            app.press("ctrl+y");

            assert_eq!(rows(&held).last().unwrap(), CONFIRM, "{key}: the held d ended the confirmation:\n{held}");
            assert!(sent.borrow().is_empty(), "{key}: sent {:?}", sent.borrow());
            assert!(kept.contains("› asking   Write the notes"), "{key}: the list moved or left:\n{kept}");
            assert!(!kept.contains("Delete “"), "{key}: the confirmation stays:\n{kept}");
        }
        let (app, sent) = confirming(80, 24);
        app.advance(ARM_AFTER);
        app.key(KeyEvent { kind: KeyEventKind::Repeat, ..ctrl_y });
        let sent_held = deletes(&sent);
        app.press("ctrl+y");
        assert!(sent_held.is_empty(), "a repeated ctrl+y deleted");
        assert_eq!(deletes(&sent), [4]);
    }

    /// On a page too short or too narrow for the confirmation to show whole, nothing is confirmed: Ctrl+Y deletes
    /// nothing. Asked again once the page is large enough, the confirmation confirms after the half second.
    #[test]
    fn a_confirmation_that_cannot_show_whole_never_confirms() {
        for (width, height) in [(80, 4), (12, 24), (60, 5)] {
            let (app, sent) = confirming(width, height);
            app.advance(ARM_AFTER * 2);
            let frame = settled(&app);
            app.press("ctrl+y");
            let sent_small = deletes(&sent);
            app.resize(80, 24);
            app.press("d");
            app.advance(ARM_AFTER);
            app.press("ctrl+y");

            assert!(!frame.contains("ctrl+y"), "{width}x{height}:\n{frame}");
            assert!(sent_small.is_empty(), "{width}x{height}: deleted though the confirmation was not whole");
            assert_eq!(deletes(&sent), [4], "{width}x{height}");
        }
    }

    /// A thread the daemon deletes leaves the list, the cursor taking the thread after it, or else the one before.
    /// A confirmation of its deletion ends saying it has gone, and one that cannot reach the daemon ends saying so.
    #[test]
    fn a_thread_deleted_leaves_the_list_and_a_confirmation_that_cannot_be_carried_out_says_why() {
        let (app, sent) = confirming(80, 24);
        app.proxy().send(DaemonMessage::Unlisted { thread: ThreadId(4) }).unwrap();
        let unlisted = settled(&app);
        app.press("down");
        app.press("d");
        app.proxy().send(DaemonMessage::Unlisted { thread: ThreadId(1) }).unwrap();
        let before = settled(&app);
        app.press("d");
        app.proxy().send(dropped()).unwrap();
        let disconnected = settled(&app);
        app.press("d");
        let pressed_disconnected = settled(&app);

        assert_eq!(
            rows(&unlisted)[..4],
            ["Threads", "~/project", "› working Fix the flaky test test", "idle Earlier question test"]
        );
        assert!(!unlisted.contains("Delete “"), "{unlisted}");
        assert!(before.contains("That thread has been deleted."), "{before}");
        assert!(before.contains("› failed   Deploy the site"), "the cursor did not take the thread after:\n{before}");
        for frame in [&disconnected, &pressed_disconnected] {
            assert!(frame.contains("Not deleted, as the daemon could not be reached."), "{frame}");
            assert!(!frame.contains("Delete “"), "{frame}");
        }
        assert!(sent.borrow().is_empty(), "sent {:?}", sent.borrow());
    }

    /// The daemon answers a deletion it refuses with why, which the list says, as it shows anything from outside.
    #[test]
    fn a_deletion_the_daemon_refuses_says_why() {
        let (app, _) = confirming(80, 24);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        let refused = "its file has been replaced by another, which is left as it is".to_owned();
        app.proxy().send(DaemonMessage::Refused { reason: refused }).unwrap();
        let refused = settled(&app);

        let said = "Cannot delete it: its file has been replaced by another, which is left as it is";
        assert!(rows(&refused).join(" ").contains(said), "{refused}");
        assert!(refused.contains("› asking   Write the notes"), "{refused}");
    }

    /// A thread whose deletion awaits the daemon's answer says so in its row, and takes no second deletion, so that
    /// a link that drops then cannot say a deletion that may have been carried out was not.
    #[test]
    fn a_thread_whose_deletion_awaits_its_answer_says_so_and_takes_no_second() {
        let (app, sent) = confirming(80, 24);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        let awaiting = settled(&app);
        app.press("d");
        let again = settled(&app);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        app.proxy().send(dropped()).unwrap();
        let dropped = rows(&settled(&app)).join(" ");

        assert!(awaiting.contains("› deleting Write the notes"), "{awaiting}");
        assert!(!again.contains("Delete “"), "a second deletion was asked:\n{again}");
        assert_eq!(deletes(&sent), [4]);
        assert!(!dropped.contains("Not deleted"), "{dropped}");
        assert!(dropped.contains("which it may have carried out"), "{dropped}");
    }

    /// The daemon's answer to a deletion shows in the list, and the thread leaves it with that answer, if not before.
    #[test]
    fn a_deletion_the_daemon_carries_out_says_so_and_the_thread_leaves_the_list() {
        let (app, _) = confirming(80, 24);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        app.proxy().send(DaemonMessage::Deleted { thread: ThreadId(4), not_removed: None }).unwrap();
        let deleted = settled(&app);

        assert!(deleted.contains("Deleted “Write the notes”."), "{deleted}");
        assert!(!deleted.contains("deleting"), "{deleted}");
        assert!(rows(&deleted).iter().all(|row| !row.ends_with("Write the notes test")), "{deleted}");
    }

    /// The list of [`threads`] at 80 by 24, in which "Write the notes", chosen, works in a worktree the daemon made,
    /// shown, with its deletion asked to be confirmed, and the daemon's answer to what deleting it could remove of the
    /// worktree, `removable`, come.
    fn confirming_worktree(removable: Option<Removable>) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let mut threads = threads();
        threads[3].worktree = true;
        let (app, sent) = listing(80, 24, threads);
        app.press("ctrl+t");
        app.press("d");
        settled(&app);
        app.proxy().send(DaemonMessage::Worktree { thread: ThreadId(4), removable }).unwrap();
        (app, sent)
    }

    /// The worktree "Write the notes" works in, which no other thread does, holding `uncommitted`.
    fn worktree(uncommitted: Option<Uncommitted>) -> Option<Removable> {
        let folder = "/home/someone/.local/state/nullcode/worktrees/project/nullcode-1".to_owned();
        Some(Removable { folder, uncommitted })
    }

    /// Each deletion sent, as its thread's number and whether it removes the thread's worktree.
    fn deletions(sent: &RefCell<Vec<ClientMessage>>) -> Vec<(u64, bool)> {
        let sent = sent.borrow();
        sent.iter()
            .filter_map(|message| match message {
                ClientMessage::Delete { thread, remove_worktree } => Some((thread.0, *remove_worktree)),
                _ => None,
            })
            .collect()
    }

    /// D on a thread in a worktree the daemon made asks the daemon what deleting it could remove, and on one in no such
    /// worktree asks nothing. A worktree no other thread works in is offered: once the confirmation has shown, ctrl+w
    /// deletes the thread with it and ctrl+y the thread alone; and the confirmation says what removing it would lose.
    #[test]
    fn a_thread_alone_in_its_worktree_offers_ctrl_w_to_delete_the_worktree_too_saying_what_it_would_lose() {
        let (app, sent) = confirming_worktree(worktree(Some(Uncommitted { changed: 2, untracked: 1 })));
        let asked: Vec<ClientMessage> = sent.borrow().clone();
        app.advance(ARM_AFTER);
        let offered = rows(&settled(&app)).join(" ");
        app.press("ctrl+w");
        let (again, again_sent) = confirming_worktree(worktree(Some(Uncommitted::default())));
        again.advance(ARM_AFTER);
        let clean = rows(&settled(&again)).join(" ");
        again.press("ctrl+y");
        let (plain, plain_sent) = listing(80, 24, threads());
        plain.press("ctrl+t");
        plain.press("d");

        assert_eq!(asked, [ClientMessage::Worktree { thread: ThreadId(4) }]);
        assert!(offered.contains("ctrl+w"), "{offered}");
        assert!(offered.contains("2 uncommitted changes") && offered.contains("1 untracked file"), "{offered}");
        assert!(!clean.contains("loses"), "{clean}");
        assert_eq!(deletions(&sent), [(4, true)]);
        assert_eq!(deletions(&again_sent), [(4, false)]);
        assert!(plain_sent.borrow().is_empty(), "asked of a thread in no worktree: {:?}", plain_sent.borrow());
    }

    /// A thread whose worktree the daemon does not offer, as one another thread works in, is asked of as any other,
    /// and ctrl+w then keeps it, as any key but ctrl+y does.
    #[test]
    fn a_worktree_the_daemon_does_not_offer_is_not_offered_and_ctrl_w_keeps_the_thread() {
        let (app, sent) = confirming_worktree(None);
        app.advance(ARM_AFTER);
        let asked = settled(&app);
        app.press("ctrl+w");
        let kept = settled(&app);

        assert!(asked.contains("ctrl+y") && !asked.contains("ctrl+w"), "{asked}");
        assert_eq!(deletions(&sent), []);
        assert!(!kept.contains("Delete “"), "the confirmation stays:\n{kept}");
    }

    /// The answer to a deletion with the worktree that Git would not remove says so, with the daemon's reason, and the
    /// thread leaves the list all the same.
    #[test]
    fn a_deletion_whose_worktree_was_not_removed_says_why() {
        let (app, _) = confirming_worktree(worktree(Some(Uncommitted::default())));
        app.advance(ARM_AFTER);
        app.press("ctrl+w");
        let not_removed = Some("Git would not remove the worktree".to_owned());
        app.proxy().send(DaemonMessage::Deleted { thread: ThreadId(4), not_removed }).unwrap();
        let said = rows(&settled(&app)).join(" ");

        assert!(said.contains("not removed: Git would not remove the worktree"), "{said}");
        assert!(!said.contains("Write the notes worktree test"), "{said}");
    }
}
