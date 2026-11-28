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
    theme: Theme,
}

/// What follows the thread's name where the daemon deleted it without knowing that everything it ran for the thread,
/// its agent and its terminal and what each started, had ended.
pub const DELETED_OUTLIVED: &str =
    ", though the daemon could not tell that everything it ran for it had ended: some of it may still be running.";

/// A deletion sent to the daemon that has yet to be answered.
struct Deletion {
    /// The thread's title as it was when the deletion was confirmed.
    title: String,
    /// Whether it removes the thread's worktree.
    remove_worktree: bool,
    /// Whether the connection it was sent on has ended, so that only a list on a later one can show whether it was
    /// carried out.
    dropped: bool,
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
    /// An empty list, hidden, which shows folders in `home`, the home directory, from a `~`.
    pub fn new(app: &App, home: Option<String>) -> Self {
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
            theme,
        }
    }

    /// Replaces every summary with `threads`, as the daemon lists them on the connection the link is on. A
    /// confirmation asked of the list as it stood before ends unconfirmed. Each deletion sent on a connection that
    /// has ended is answered as far as it can be: the list shows whether the daemon still has the thread, and says
    /// so.
    pub fn replace(&mut self, app: &App, threads: Vec<ThreadSummary>) {
        self.threads = threads.into_iter().map(|thread| (thread.id, thread)).collect();
        self.listed = true;
        if self.confirming.take().is_some() {
            self.tell("Not deleted, as the daemon listed its threads again as it was asked: d asks again.".to_owned());
        }
        let dropped: Vec<ThreadId> =
            self.deleting.iter().filter(|(_, deletion)| deletion.dropped).map(|(thread, _)| *thread).collect();
        let settled: Vec<(ThreadId, Deletion)> =
            dropped.into_iter().filter_map(|thread| Some((thread, self.deleting.remove(&thread)?))).collect();
        let said = match settled.as_slice() {
            [] => return,
            [(thread, Deletion { title, .. })] => {
                let named = named(app, title);
                let lists = if self.threads.contains_key(thread) { "still lists" } else { "no longer lists" };
                format!(
                    "The link to the daemon dropped before it answered the deletion of {named}, which the daemon {lists}."
                )
            }
            several => format!(
                "The link to the daemon dropped before it answered {} deletions: the list shows which of those threads \
                 the daemon still has.",
                several.len()
            ),
        };
        self.said = Some(Said { text: said, refusing: false });
    }

    /// Takes it that the connection the threads were listed on has ended, so that until the next lists them their
    /// numbers may name other conversations, and no deletion sent on it will be answered.
    pub fn unlist(&mut self) {
        self.listed = false;
        for deletion in self.deleting.values_mut() {
            deletion.dropped = true;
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

    /// How many threads but `besides` ask the user's permission.
    pub fn asking_besides(&self, besides: Option<ThreadId>) -> usize {
        let asks = |thread: &&ThreadSummary| thread.state == ThreadState::Asking && Some(thread.id) != besides;
        self.threads.values().filter(asks).count()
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
        self.deleting.insert(thread, Deletion { title, remove_worktree, dropped: false });
    }

    /// Takes it that the daemon has carried out the deletion of `thread`, which the list then says, taking the
    /// thread out if it has yet to, and saying too, unless `ended`, that something its agent started may still run,
    /// and, of a deletion with its worktree, whether the worktree went, which `not_removed` says why not.
    pub fn deleted(&mut self, app: &App, thread: ThreadId, ended: bool, not_removed: Option<&str>) {
        let Some(Deletion { title, remove_worktree, .. }) = self.deleting.remove(&thread) else { return };
        self.remove(thread);
        let named = named(app, &title);
        let what = if remove_worktree && not_removed.is_none() { format!("{named} and its worktree") } else { named };
        let mut said = if ended { format!("Deleted {what}.") } else { format!("Deleted {what}{DELETED_OUTLIVED}") };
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

    /// Whether a deletion the daemon has yet to answer awaits it.
    pub fn awaits_answers(&self) -> bool {
        !self.deleting.is_empty()
    }

    /// Stops waiting for an answer to any deletion, as once the link says no connection will come to give one.
    pub fn unanswered(&mut self) {
        self.deleting.clear();
    }

    /// Chooses the first thread that asks, but `shown`, the thread the screen shows; else `shown`; else the thread
    /// chosen before.
    fn choose_for(&mut self, shown: Option<ThreadId>) {
        let rows = rows(&self.threads);
        let threads = rows.iter().filter_map(|row| match row {
            Row::Thread(thread) => Some(*thread),
            Row::Folder(_) => None,
        });
        let asking = threads.clone().find(|thread| thread.state == ThreadState::Asking && Some(thread.id) != shown);
        let chosen = asking.map(|thread| thread.id).or(shown.filter(|shown| self.threads.contains_key(shown)));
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
        let title = cut_end(app, "Threads", inside);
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
    let mut threads: Vec<&ThreadSummary> = threads.values().collect();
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
    use nullcode_protocol::{ClientMessage, DaemonMessage, Head, Removable, Uncommitted};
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

    /// The list holds on a small terminal: at 30 columns and in 9 rows, a long folder is cut from its start and a
    /// long title at its end, the agent gives way, and the thread chosen stays in view with any folder above it.
    #[test]
    fn the_list_holds_at_30_columns_and_in_9_rows_and_keeps_the_thread_chosen_in_view() {
        let long = "/home/someone/work/clients/northwind/website";
        let mut threads: Vec<ThreadSummary> = (1..=12)
            .map(|id| summary(id, long, &format!("Thread {id} on a rather long subject"), ThreadState::Idle))
            .collect();
        threads.push(summary(13, "/srv/api", "Short", ThreadState::Working));
        let (app, _) = listing(30, 9, threads);
        app.press("ctrl+t");
        let first = settled(&app);
        for _ in 0..12 {
            app.press("down");
        }
        let last = settled(&app);
        for _ in 0..12 {
            app.press("up");
        }
        let top = settled(&app);

        for frame in [&first, &last, &top] {
            assert_eq!(frame.lines().count(), 9, "{frame}");
            assert!(frame.lines().all(|row| row.chars().count() <= 30), "{frame}");
        }
        let thread = |id| format!("idle Thread {id} on a ra…");
        let mut expected = vec!["Threads".to_owned()];
        expected.extend((2..=7).rev().map(thread));
        expected.extend(["› idle Thread 1 on a ra…".to_owned(), "enter open · n new thread".to_owned()]);
        assert_eq!(rows(&first), expected, "{first}");
        let expected = ["/srv/api", "› working Short", "enter open · n new thread"];
        assert_eq!(rows(&last)[6..], expected, "{last}");
        let expected =
            ["Threads", "…k/clients/northwind/website", "› idle Thread 12 on a r…", "idle Thread 11 on a r…"];
        assert_eq!(rows(&top)[..4], expected, "{top}");
    }

    /// A title of wide characters, or one with an emoji, is cut to the columns the terminal draws it in, so the agent
    /// stays at the end of its row.
    #[test]
    fn a_title_of_wide_characters_is_cut_to_the_columns_it_takes_and_the_agent_keeps_its_place() {
        let threads = vec![
            summary(1, PROJECT, "修复套接字模块里不稳定的测试", ThreadState::Idle),
            summary(2, PROJECT, "Ship it 🚀🚀🚀🚀🚀🚀🚀🚀🚀🚀🚀🚀", ThreadState::Idle),
        ];
        let (app, _) = listing(40, 9, threads);
        app.press("ctrl+t");
        let frame = settled(&app);

        let ends: Vec<_> = frame.lines().map(|row| row.trim_end().to_owned()).collect();
        assert!(ends[2].ends_with("…  test"), "{frame}");
        assert!(ends[3].ends_with("…  test"), "{frame}");
    }

    /// The thread chosen is always one the list draws, at any size, so enter opens only a thread the user sees, and
    /// nothing where no thread fits. Nothing in the list's own lines wraps to take a row it counted for threads: not
    /// its bar, not a refusal.
    #[test]
    fn the_thread_chosen_is_always_a_drawn_row_and_enter_opens_nothing_where_none_fits() {
        // None is the thread the screen shows, which enter goes back to rather than opens. A folder's name, which
        // comes from outside, may hold line breaks.
        let threads = |folder: &str| -> Vec<ThreadSummary> {
            (2..=6)
                .map(|id| {
                    let state = if id == 6 { ThreadState::Asking } else { ThreadState::Idle };
                    summary(id, folder, &format!("T{id}"), state)
                })
                .collect()
        };
        let sizes = [(16, 5), (16, 4), (16, 3), (16, 2), (30, 9), (10, 6), (5, 6), (4, 6), (3, 6), (2, 6)];
        for (folder, (width, height)) in
            [PROJECT, "/srv/one\ntwo\r\nthree"].into_iter().flat_map(|folder| sizes.map(|size| (folder, size)))
        {
            for (key, presses) in [("down", 0), ("down", 2), ("down", 5), ("up", 5)] {
                let (app, sent) = listing(width, height, threads(folder));
                app.press("ctrl+t");
                for _ in 0..presses {
                    app.press(key);
                }
                let frame = settled(&app);
                app.press("enter");
                let refused = DaemonMessage::Refused { reason: "this daemon has no thread by that number".to_owned() };
                app.proxy().send(refused).unwrap();
                let after = settled(&app);
                let opens = || -> Vec<u64> {
                    let sent = sent.borrow();
                    sent.iter()
                        .filter_map(|message| match message {
                            ClientMessage::Open { thread } => Some(thread.0),
                            _ => None,
                        })
                        .collect()
                };
                let opened = opens();
                app.press("enter");

                let size = format!("{folder:?} at {width}x{height}, {presses} {key}");
                let marked = frame.lines().find(|row| row.contains('›'));
                match marked {
                    Some(row) => {
                        assert_eq!(opened.len(), 1, "{size}: {opened:?}\n{frame}");
                        // Too narrow a row shows the thread's state and no title.
                        let titled = row.contains('T');
                        assert!(
                            !titled || row.contains(&format!("T{}", opened[0])),
                            "{size}: opened {opened:?}\n{frame}"
                        );
                        let again = if after.contains('›') { 2 } else { 1 };
                        assert_eq!(opens().len(), again, "{size}: enter after the refusal\n{after}");
                    }
                    None => {
                        assert!(opened.is_empty(), "{size}: opened {opened:?}, not drawn\n{frame}");
                        assert!(height < 3 || width < 3, "{size}: no thread is drawn\n{frame}");
                    }
                }
            }
        }
    }

    /// Why the daemon would not open a thread shows whole, in as many rows as it needs, taken from the threads';
    /// only when the list has fewer rows than that is it cut, and then the threads give way to it.
    #[test]
    fn a_refusal_shows_whole_in_the_rows_it_needs_taken_from_the_threads() {
        let refused = || DaemonMessage::Refused { reason: "this daemon has no thread by that number".to_owned() };
        let mut frames = Vec::new();
        for height in [9, 4, 3] {
            let (app, _) = listing(30, height, threads());
            app.press("ctrl+t");
            app.press("down");
            app.press("enter");
            app.proxy().send(refused()).unwrap();
            frames.push(settled(&app));
        }

        let whole = ["Cannot open it: this daemon", "has no thread by that number", "enter open · n new thread"];
        assert_eq!(rows(&frames[0])[6..], whole, "{}", frames[0]);
        assert!(frames[0].contains('›'), "{}", frames[0]);
        assert_eq!(rows(&frames[1])[1..], whole, "{}", frames[1]);
        assert_eq!(
            rows(&frames[2])[1..],
            ["Cannot open it: this daemon…", "enter open · n new thread"],
            "{}",
            frames[2]
        );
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

    /// The confirmation names what it deletes as it shows now: a title that changes, or a page that changes size,
    /// starts the half second over, and the title shows on one line, cut to fit, whatever it holds.
    #[test]
    fn a_confirmation_that_changes_as_it_asks_confirms_only_once_the_change_has_shown_for_half_a_second() {
        let (app, sent) = confirming(80, 24);
        app.advance(ARM_AFTER / 2);
        let retitled = "A title\nfrom outside \u{1b}[31mthat runs on past the end of the page and further still";
        app.proxy().send(listed(summary(4, PROJECT, retitled, ThreadState::Asking))).unwrap();
        let changed = settled(&app);
        app.advance(ARM_AFTER / 2);
        let after_change = settled(&app);
        app.advance(ARM_AFTER / 2);
        let armed = settled(&app);
        app.resize(60, 24);
        let resized = settled(&app);
        app.advance(ARM_AFTER);
        let armed_again = settled(&app);
        app.press("ctrl+y");

        let named = changed.lines().find(|row| row.contains("Delete “")).unwrap_or_default().trim_end();
        assert!(named.ends_with("…”?") && !named.contains('\u{1b}'), "{changed}");
        assert!(named.chars().count() <= 79, "{changed}");
        assert!(!after_change.contains("ctrl+y"), "the key acts before the new title had shown for half a second");
        assert!(armed.contains("ctrl+y delete"), "{armed}");
        assert!(!resized.contains("ctrl+y"), "the key acts before the resized confirmation had shown:\n{resized}");
        assert!(armed_again.contains("ctrl+y delete"), "{armed_again}");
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

    /// Where the question cannot show whole at the terminal's size, D asks nothing and the list says the terminal is
    /// too small to ask, and a question that stops fitting as the terminal shrinks ends saying the same; Ctrl+Y then
    /// deletes nothing and says nothing of the half second.
    #[test]
    fn a_question_that_cannot_show_whole_is_not_asked_and_the_list_says_the_terminal_is_too_small() {
        let small = [(60, 5), (20, 12)];
        let mut frames = Vec::new();
        for (width, height) in small {
            let (app, sent) = confirming(width, height);
            frames.push((format!("{width}x{height}"), settled(&app), sent, app));
        }
        let (app, sent) = confirming(80, 24);
        app.advance(ARM_AFTER);
        app.resize(60, 5);
        frames.push(("80x24 shrunk to 60x5".to_owned(), settled(&app), sent, app));

        for (size, frame, sent, app) in frames {
            app.advance(ARM_AFTER * 2);
            app.press("ctrl+y");
            let after = rows(&settled(&app)).join(" ");
            let said = rows(&frame).join(" ");
            assert!(said.contains(TOO_SMALL), "{size}: the list did not say why it asked nothing:\n{frame}");
            assert!(!said.contains("Delete") && !said.contains("removes its record"), "{size}: it asked:\n{frame}");
            assert!(!after.contains("Kept") && !after.contains("half a second"), "{size}: {after}");
            assert_eq!(deletes(&sent), Vec::<u64>::new(), "{size}");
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

    /// The thread `id` in [`PROJECT`], with nothing in it yet, as the daemon opens it.
    fn opened(id: u64) -> DaemonMessage {
        DaemonMessage::Opened { thread: nullcode_protocol::Thread::new(ThreadId(id), "test", PROJECT) }
    }

    /// Nothing of a confirmation outlives it. One left as a thread chosen before it opens and hides the list, and
    /// the list then shown again, leaves no key armed for the next, which on a page too small to show it whole
    /// never confirms, and no timer to name the confirming key over the list's own keys.
    #[test]
    fn a_confirmation_ended_by_the_list_hiding_leaves_nothing_armed_and_no_timer_behind() {
        let (app, sent) = listing(60, 24, threads());
        app.press("ctrl+t");
        app.press("down");
        app.press("enter");
        app.press("d");
        app.advance(ARM_AFTER);
        app.proxy().send(opened(2)).unwrap();
        settled(&app);
        app.press("ctrl+t");
        app.resize(60, 5);
        app.press("d");
        app.advance(Duration::from_millis(50));
        app.press("ctrl+y");
        let sent_small = deletes(&sent);

        let (app, _) = listing(80, 24, threads());
        app.press("ctrl+t");
        app.press("down");
        app.press("enter");
        app.press("d");
        app.advance(ARM_AFTER / 5);
        app.proxy().send(opened(2)).unwrap();
        settled(&app);
        app.press("ctrl+t");
        app.advance(ARM_AFTER);
        let back = settled(&app);

        assert!(sent_small.is_empty(), "deleted with no confirmation on screen whole");
        assert!(!back.contains("ctrl+y"), "a confirmation that ended named its key over the list's:\n{back}");
        assert!(back.contains("d delete"), "{back}");
    }

    /// Ctrl+Y before the confirmation's key acts keeps the thread, as any other key does, so that a Ctrl+Y held down,
    /// on a terminal that sends each repeat as a press, finds nothing to confirm once the key would act.
    #[test]
    fn ctrl_y_before_its_moment_keeps_the_thread_and_held_down_never_confirms() {
        let (app, sent) = confirming(80, 24);
        app.advance(ARM_AFTER / 5);
        app.press("ctrl+y");
        let kept = settled(&app);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        let after = settled(&app);

        assert!(deletes(&sent).is_empty(), "a ctrl+y held from before its moment deleted");
        for frame in [&kept, &after] {
            assert!(!frame.contains("Delete “"), "the confirmation stays:\n{frame}");
        }
        assert!(kept.contains("› asking   Write the notes"), "{kept}");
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
        let unsent: Vec<ClientMessage> = sent.borrow()[1..].to_vec();
        app.proxy().send(crate::link::Disconnected { unsent, ..dropped() }).unwrap();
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
        app.proxy().send(DaemonMessage::Deleted { thread: ThreadId(4), ended: true, not_removed: None }).unwrap();
        let deleted = settled(&app);

        assert!(deleted.contains("Deleted “Write the notes”."), "{deleted}");
        assert!(!deleted.contains("deleting"), "{deleted}");
        assert!(rows(&deleted).iter().all(|row| !row.ends_with("Write the notes test")), "{deleted}");
    }

    /// A deletion the daemon carried out without knowing that everything it ran for the thread has ended says so, as the
    /// thread leaves the list.
    #[test]
    fn a_deletion_of_which_something_may_still_run_says_so() {
        let (app, _) = confirming(80, 24);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        app.proxy().send(DaemonMessage::Deleted { thread: ThreadId(4), ended: false, not_removed: None }).unwrap();
        let deleted = rows(&settled(&app)).join(" ");

        assert!(deleted.contains(DELETED_OUTLIVED), "{deleted}");
        assert!(!deleted.contains("deleting") && !deleted.contains("Write the notes test"), "{deleted}");
    }

    /// A refusal that comes once the user has left the list shows when the list next shows.
    #[test]
    fn a_refusal_that_comes_after_the_list_was_left_shows_when_it_next_shows() {
        let (app, _) = confirming(80, 24);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");
        app.press("escape");
        let reason = "its file has been replaced by another, which is left as it is".to_owned();
        app.proxy().send(DaemonMessage::Refused { reason }).unwrap();
        settled(&app);
        app.press("ctrl+t");
        let shown = rows(&settled(&app)).join(" ");

        assert!(shown.contains("Cannot delete it: its file has been replaced by another"), "{shown}");
    }

    /// A thread with no title yet is named as the new thread it is, and deleted as any other.
    #[test]
    fn a_thread_with_no_title_is_asked_of_as_a_new_thread_and_deleted_once_confirmed() {
        let mut threads = threads();
        threads.push(summary(5, PROJECT, "", ThreadState::Idle));
        let (app, sent) = listing(80, 24, threads);
        app.press("ctrl+t");
        for _ in 0..4 {
            app.press("up");
        }
        app.press("d");
        let asked = settled(&app);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");

        assert!(asked.contains("Delete this new thread?"), "{asked}");
        assert_eq!(deletes(&sent), [5]);
    }

    /// The list of [`threads`] at 80 by 24, in which "Write the notes", chosen, works in a worktree the daemon made,
    /// shown, with its deletion asked to be confirmed, and the daemon's answer to what deleting it could remove of the
    /// worktree, `removable`, come.
    fn confirming_worktree(removable: Option<Removable>) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>, String) {
        let mut threads = threads();
        threads[3].worktree = true;
        let (app, sent) = listing(80, 24, threads);
        app.press("ctrl+t");
        app.press("d");
        let asking = settled(&app);
        app.proxy().send(DaemonMessage::Worktree { thread: ThreadId(4), removable }).unwrap();
        (app, sent, asking)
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

    /// D on a thread in a worktree the daemon made asks the daemon what deleting it could remove before its
    /// confirmation acts, and on one in no such worktree asks nothing. A worktree no other thread works in is offered:
    /// ctrl+w deletes the thread with it, ctrl+y the thread alone, each once the confirmation has shown whole for half a
    /// second, and the branch stays either way.
    #[test]
    fn a_thread_alone_in_its_worktree_offers_ctrl_w_to_delete_the_worktree_too() {
        let (app, sent, asking) = confirming_worktree(worktree(Some(Uncommitted::default())));
        let asked: Vec<ClientMessage> = sent.borrow().clone();
        let offered = settled(&app);
        app.advance(ARM_AFTER);
        let armed = settled(&app);
        app.press("ctrl+w");
        let (again, again_sent, _) = confirming_worktree(worktree(Some(Uncommitted::default())));
        again.advance(ARM_AFTER);
        again.press("ctrl+y");
        let (plain, plain_sent) = listing(80, 24, threads());
        plain.press("ctrl+t");
        plain.press("d");

        assert_eq!(asked, [ClientMessage::Worktree { thread: ThreadId(4) }]);
        assert!(asking.contains("Delete “Write the notes”?") && !asking.contains("ctrl+"), "{asking}");
        let offer = [
            "Delete “Write the notes”?",
            "Null Code removes its record from disk, for good. The provider's own",
            "transcript of it, if it keeps one, is left alone.",
            "It is the only thread in its worktree, nullcode-1, which ctrl+w removes with",
            "it. Its branch stays either way.",
        ];
        assert_eq!(rows(&offered)[rows(&offered).len() - 5..], offer, "{offered}");
        assert!(!offered.contains("ctrl+y delete"), "the keys are named before they act:\n{offered}");
        let keys = "ctrl+y delete · ctrl+w delete with worktree · any other key keeps it";
        assert_eq!(rows(&armed).last().unwrap(), keys, "{armed}");
        assert_eq!(deletions(&sent), [(4, true)]);
        assert_eq!(deletions(&again_sent), [(4, false)]);
        assert!(plain_sent.borrow().is_empty(), "asked of a thread in no worktree: {:?}", plain_sent.borrow());
    }

    /// The confirmation says in a line what removing the worktree would lose, as the daemon counts it, or that Git
    /// could not say; a worktree that would lose nothing says nothing of it.
    #[test]
    fn the_confirmation_says_what_removing_the_worktree_would_lose() {
        let losing = |uncommitted| {
            let (app, _, _) = confirming_worktree(worktree(uncommitted));
            app.advance(ARM_AFTER);
            let frame = settled(&app);
            let rows = rows(&frame);
            rows[rows.len() - 2].clone()
        };

        let one_of_each = losing(Some(Uncommitted { changed: 1, untracked: 1 }));
        let several = losing(Some(Uncommitted { changed: 3, untracked: 2 }));
        let changes_only = losing(Some(Uncommitted { changed: 2, untracked: 0 }));
        let unknown = losing(None);

        assert_eq!(one_of_each, "Removing it loses 1 uncommitted change and 1 untracked file.");
        assert_eq!(several, "Removing it loses 3 uncommitted changes and 2 untracked files.");
        assert_eq!(changes_only, "Removing it loses 2 uncommitted changes.");
        assert_eq!(unknown, "Git could not say what removing it would lose.");
    }

    /// A thread whose worktree the daemon will not offer, as one another thread works in, is asked of as any other,
    /// and ctrl+w then keeps it, as any key but ctrl+y does.
    #[test]
    fn a_worktree_the_daemon_does_not_offer_is_not_offered_and_ctrl_w_keeps_the_thread() {
        let (app, sent, _) = confirming_worktree(None);
        app.advance(ARM_AFTER);
        let asked = settled(&app);
        app.press("ctrl+w");
        let kept = settled(&app);

        assert_eq!(rows(&asked).last().unwrap(), CONFIRM, "{asked}");
        assert!(!asked.contains("worktree,"), "{asked}");
        assert_eq!(deletions(&sent), []);
        assert!(!kept.contains("Delete “"), "the confirmation stays:\n{kept}");
    }

    /// The answer to a deletion with the worktree says whether the worktree went, and why not if it did not, the
    /// thread deleted either way.
    #[test]
    fn a_deletion_with_its_worktree_says_whether_the_worktree_went() {
        let answered = |not_removed: Option<&str>| {
            let (app, _, _) = confirming_worktree(worktree(Some(Uncommitted::default())));
            app.advance(ARM_AFTER);
            app.press("ctrl+w");
            let not_removed = not_removed.map(str::to_owned);
            app.proxy().send(DaemonMessage::Deleted { thread: ThreadId(4), ended: true, not_removed }).unwrap();
            rows(&settled(&app)).join(" ")
        };

        let removed = answered(None);
        let refused = answered(Some("Git would not remove the worktree"));

        assert!(removed.contains("Deleted “Write the notes” and its worktree."), "{removed}");
        let said = "Deleted “Write the notes”. Its worktree was not removed: Git would not remove the worktree.";
        assert!(refused.contains(said), "{refused}");
        assert!(!refused.contains("Write the notes test"), "{refused}");
    }

    /// A branch's name comes from outside, so it shows in a thread's row as one line of its words, starting with a
    /// character of its own, and every row, measured whole, fits the terminal at every width, whatever the name holds.
    #[test]
    fn a_branch_shows_in_its_row_as_one_tidy_line_and_the_row_fits_whatever_the_branch_holds() {
        let on = |id, head: &str| ThreadSummary {
            head: Some(Head::Branch(head.to_owned())),
            worktree: true,
            ..summary(id, PROJECT, "Fix it", ThreadState::Idle)
        };
        let threads = vec![
            on(1, "feat/login\n"),
            on(2, "\u{0301}feat \x1b[31mlogin\x1b[0m"),
            on(3, "\u{FE0F}修复/套接字"),
            on(4, "\u{2764}\u{FE0F}"),
            on(5, "\x07"),
        ];
        let (app, _) = listing(80, 12, threads);
        app.press("ctrl+t");

        let frame = settled(&app);

        let expected = [
            "idle Fix it worktree test",
            "idle Fix it worktree \u{2764}\u{FE0F} test",
            "idle Fix it worktree 修复/套接字 test",
            "idle Fix it worktree feat login test",
            "› idle Fix it worktree feat/login test",
        ];
        assert_eq!(rows(&frame)[2..7], expected, "{frame}");
        for width in 1..60 {
            app.resize(width, 12);
            let frame = settled(&app);
            for line in frame.lines() {
                assert!(columns(&app, line) <= usize::from(width), "at {width}: {line:?}\n{frame}");
            }
        }
    }

    /// Each thread names where its folder stands in Git between its title and its agent, marked when the folder is a
    /// worktree the daemon made; as the row narrows the agent gives way first, then the branch, whole, and a thread
    /// in no repository names none.
    #[test]
    fn a_thread_names_its_branch_before_its_agent_which_gives_way_first() {
        let on = |id, title: &str, head: Option<Head>, worktree| ThreadSummary {
            head,
            worktree,
            ..summary(id, PROJECT, title, ThreadState::Idle)
        };
        let threads = vec![
            on(1, "Plain", None, false),
            on(2, "On main", Some(Head::Branch("main".to_owned())), false),
            on(3, "Off it", Some(Head::Detached("1a2b3c4".to_owned())), false),
            on(4, "Made", Some(Head::Branch("nullcode-1".to_owned())), true),
            on(5, "Made, gone", None, true),
        ];
        let mut frames = Vec::new();
        for width in [80, 40, 33] {
            let (app, _) = listing(width, 12, threads.clone());
            app.press("ctrl+t");
            frames.push(settled(&app));
        }

        let expected = [
            "idle Made, gone worktree test",
            "idle Made worktree nullcode-1 test",
            "idle Off it 1a2b3c4 test",
            "idle On main main test",
            "› idle Plain test",
        ];
        assert_eq!(rows(&frames[0])[2..7], expected, "{}", frames[0]);
        let expected = [
            "idle Made, gone worktree",
            "idle Made",
            "idle Off it 1a2b3c4 test",
            "idle On main main test",
            "› idle Plain test",
        ];
        assert_eq!(rows(&frames[1])[2..7], expected, "{}", frames[1]);
        let expected = ["idle Made, gone", "idle Made", "idle Off it", "idle On main main", "› idle Plain test"];
        assert_eq!(rows(&frames[2])[2..7], expected, "{}", frames[2]);
    }
}
