//! The list of the daemon's threads, under each folder: where each stands, what it is about, and its agent.
//!
//! The list is drawn from the daemon's summaries alone, as it last told them, and only the rows that fit are given
//! widgets, so a list of hundreds costs what a screenful does.
//!
//! A thread is deleted from the list only once the user confirms it, by a key that is never text, pressed once the
//! confirmation has been on screen, unchanged and whole, for [`ARM_AFTER`], as a request's answer keys are.

use crate::conversation::ARM_AFTER;
use crate::fit::{
    columns, cut_end, cut_start, fitted, folder_as_shown, one_line, shown_reason, wrapped, wrapped_within,
};
use nullcode_protocol::{ThreadId, ThreadState, ThreadSummary};
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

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
    /// The thread to delete, as the user has confirmed.
    Delete(ThreadId),
}

pub struct List {
    pub view: View,
    title: Text,
    status: Text,
    rows: View,
    /// Why the daemon would not open or delete a thread, until the next key.
    refusal: Option<String>,
    /// The deletion the user is asked to confirm, if one is.
    confirming: Option<Confirming>,
    arming: Arming,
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

/// A deletion of `thread` the user is asked to confirm.
struct Confirming {
    thread: ThreadId,
    /// What the confirmation showed when last drawn, if it showed whole, as the confirming key's moment counts from.
    shown: Option<Vec<String>>,
}

/// Whether the key that confirms a deletion acts, shared with the timer that lets it, and the moment the timer counts
/// for, which starts over whenever what the confirmation shows changes.
#[derive(Clone, Default)]
struct Arming {
    armed: Rc<Cell<bool>>,
    moment: Rc<Cell<u64>>,
}

impl Arming {
    /// Starts the moment over, with the key not acting until a timer for the new moment says it does.
    fn restart(&self) -> u64 {
        self.armed.set(false);
        self.moment.set(self.moment.get() + 1);
        self.moment.get()
    }
}

/// What a confirmation says of a deletion under the line that names the thread.
const DELETES: &str = "Null Code removes its record from disk, for good. The provider's own transcript of it, if it keeps one, is left \
     alone.";

/// The keys while a deletion asks to be confirmed, once the confirming key acts.
const CONFIRM_KEYS: &[&str] = &["ctrl+y delete", "any other key keeps it"];

/// A row of the list: a folder, above its threads, or a thread.
enum Row<'a> {
    Folder(&'a str),
    Thread(&'a ThreadSummary),
}

/// The columns a thread's state takes, its longest word and a gap.
const STATE_COLUMNS: usize = 9;

/// The fewest columns a title is cut to before the agent's name gives way to it.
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
        let threads = HashMap::new();
        let (refusal, confirming, arming, listed) = (None, None, Arming::default(), false);
        Self {
            view,
            title,
            status,
            rows,
            refusal,
            confirming,
            arming,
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

    /// Replaces every summary with `threads`, as the daemon lists them on the connection the link is on.
    pub fn replace(&mut self, threads: Vec<ThreadSummary>) {
        self.threads = threads.into_iter().map(|thread| (thread.id, thread)).collect();
        self.listed = true;
    }

    /// Takes it that the connection the threads were listed on has ended, so that until the next lists them their
    /// numbers may name other conversations.
    pub fn unlist(&mut self) {
        self.listed = false;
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

    /// Chooses the first thread that asks, but `shown`, the thread the screen shows; else `shown`; else the thread
    /// chosen before.
    pub fn choose_for(&mut self, shown: Option<ThreadId>) {
        let rows = rows(&self.threads);
        let threads = rows.iter().filter_map(|row| match row {
            Row::Thread(thread) => Some(*thread),
            Row::Folder(_) => None,
        });
        let asking = threads.clone().find(|thread| thread.state == ThreadState::Asking && Some(thread.id) != shown);
        let chosen = asking.map(|thread| thread.id).or(shown.filter(|shown| self.threads.contains_key(shown)));
        let chosen = chosen.or(self.cursor.filter(|cursor| self.threads.contains_key(cursor)));
        self.cursor = chosen.or(threads.map(|thread| thread.id).next());
        self.refusal = None;
        self.confirming = None;
    }

    /// Says, until the next key, why the daemon would not open the thread chosen: `reason`, from outside, as
    /// [`shown_reason`] shows it, so that nothing in it reaches past it.
    pub fn refuse(&mut self, app: &App, reason: &str) {
        self.tell(format!("Cannot open it: {}", shown_reason(app, reason)));
    }

    /// Says `said` where a refusal shows, until the next key.
    pub fn tell(&mut self, said: String) {
        self.refusal = Some(said);
    }

    /// Acts on `key`, and says what the user chose by it, if anything. `here` is the folder and agent of the thread
    /// the screen shows, for a new thread when the list has none to take them from.
    pub fn key(&mut self, app: &App, key: &KeyEvent, here: (&str, Option<&str>)) -> Option<Chosen> {
        let room = self.room(app);
        self.refusal = None;
        if let Some(Confirming { thread, .. }) = self.confirming {
            return self.confirm(app, key, thread);
        }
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
            self.confirming = Some(Confirming { thread: thread.id, shown: None });
        }
        None
    }

    /// Acts on `key` while the deletion of `thread` asks to be confirmed. Ctrl+Y, which is never text, confirms it,
    /// only once it has been on screen, unchanged, for [`ARM_AFTER`]; pressed or held down before then, it starts that
    /// moment over. Any other key keeps the thread, and does nothing else, and a key held down is pressed once.
    fn confirm(&mut self, app: &App, key: &KeyEvent, thread: ThreadId) -> Option<Chosen> {
        if key.matches("ctrl+y") && !self.arming.armed.get() {
            self.arm(app);
            return None;
        }
        if key.kind == KeyEventKind::Repeat {
            return None;
        }
        self.confirming = None;
        self.arming.restart();
        key.matches("ctrl+y").then_some(Chosen::Delete(thread))
    }

    /// Starts the confirming key's moment over: it acts once the confirmation has shown whole, unchanged, for
    /// [`ARM_AFTER`], and the keys then say so.
    fn arm(&self, app: &App) {
        let moment = self.arming.restart();
        if self.confirming.as_ref().is_none_or(|confirming| confirming.shown.is_none()) {
            return;
        }
        let (arming, keys) = (self.arming.clone(), self.keys.clone());
        app.set_timeout(ARM_AFTER, move |cx| {
            if arming.moment.get() == moment {
                arming.armed.set(true);
                keys.set_text(fitted(cx.app(), CONFIRM_KEYS, usize::from(cx.app().size().0)));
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
        let lines = match (&self.confirming, &self.refusal) {
            (Some(confirming), _) => self.confirmation(app, confirming.thread).map_or(0, |lines| lines.len()),
            (None, Some(refusal)) => wrapped(app, refusal, inside(width)).len(),
            (None, None) => 0,
        };
        lines.min(usize::from(height).saturating_sub(2))
    }

    /// What the confirmation of the deletion of `thread` says, whole, at the page's width: the thread it deletes, by
    /// its title, and what is and is not removed. None where too little of the title fits to tell it by.
    fn confirmation(&self, app: &App, thread: ThreadId) -> Option<Vec<String>> {
        let inside = inside(app.size().0);
        let title = one_line(app, &self.threads.get(&thread)?.title);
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
        Some([vec![naming], wrapped(app, DELETES, inside)].concat())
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
                    let (word, color) = state_word(thread.state, theme);
                    let mut room = inside.saturating_sub(2 + STATE_COLUMNS);
                    let (title, agent_name) = (one_line(app, &thread.title), one_line(app, &thread.agent));
                    let agent = 2 + columns(app, &agent_name);
                    let shows_agent = room >= TITLE_LEAST + agent;
                    if shows_agent {
                        room -= agent;
                    }
                    let title: Span<'static> = match title.as_str() {
                        "" => cut_end(app, "new thread", room).fg(theme.muted),
                        title => cut_end(app, title, room).into(),
                    };
                    // The mark keeps its columns, however narrow the row, so that a thread chosen is seen to be.
                    let mark = Text::new(app, if chosen { "› " } else { "  " }).shrink(0.0).wrap(WrapMode::None);
                    view.add(&mark);
                    view.add(&Text::new(app, word).fg(color).width(STATE_COLUMNS as u16).wrap(WrapMode::None));
                    view.add(&Text::new(app, vec![title]).grow(1.0).wrap(WrapMode::None));
                    if shows_agent {
                        let name = format!("  {agent_name}");
                        view.add(&Text::new(app, name).fg(theme.muted).wrap(WrapMode::None));
                    }
                }
            }
            self.rows.add(&view);
        }
    }

    /// Draws the notice, a refusal or the confirmation of a deletion, and the keys under it, and starts the confirming
    /// key's moment over if what the confirmation shows has changed, or it no longer shows whole. A confirmation the
    /// thread is gone from, that cannot reach the daemon, or whose thread the daemon has yet to list on the connection
    /// the link is on, ends saying why.
    fn draw_notice(&mut self, app: &App, down: bool) {
        let (width, height) = (app.size().0, usize::from(app.size().1));
        let ended = match &self.confirming {
            Some(_) if down => Some("Cannot delete it: the daemon cannot be reached"),
            Some(_) if !self.listed => Some("Cannot delete it yet: the daemon has yet to list its threads again."),
            Some(confirming) if !self.threads.contains_key(&confirming.thread) => Some("That thread has been deleted."),
            _ => None,
        };
        if let Some(ended) = ended {
            self.confirming = None;
            self.arming.restart();
            self.tell(ended.to_owned());
        }
        let Some(thread) = self.confirming.as_ref().map(|confirming| confirming.thread) else {
            let refusal = self.refusal.as_deref().unwrap_or_default();
            let refusal = wrapped_within(app, refusal, inside(width), self.notice_rows(app));
            self.notice.fg(self.theme.error).visible(!refusal.is_empty());
            self.notice.set_text(refusal.join("\n"));
            self.keys.set_text(fitted(app, KEYS, usize::from(width)));
            return;
        };
        let lines = self.confirmation(app, thread);
        let keys = fitted(app, CONFIRM_KEYS, usize::from(width));
        // Whole means every line of it, between the bar and the keys, and the confirming key named under it.
        let whole = lines.clone().filter(|lines| lines.len() + 2 <= height && keys.contains(CONFIRM_KEYS[0]));
        if self.confirming.as_ref().is_some_and(|confirming| confirming.shown != whole) {
            if let Some(confirming) = &mut self.confirming {
                confirming.shown = whole;
            }
            self.arm(app);
        }
        let shown = lines.unwrap_or_default();
        let rows = self.notice_rows(app);
        self.notice.fg(self.theme.warning).visible(rows > 0);
        self.notice.set_text(shown.into_iter().take(rows).collect::<Vec<_>>().join("\n"));
        // Until the key acts its row is kept, so that nothing moves as it comes.
        self.keys.set_text(if self.arming.armed.get() { keys } else { " ".to_owned() });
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
    use nullcode_protocol::{ClientMessage, DaemonMessage};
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
                ClientMessage::Delete { thread } => Some(thread.0),
                _ => None,
            })
            .collect()
    }

    /// D asks to confirm the deletion of the thread chosen, naming it, and saying there what is removed and that the
    /// provider's own transcript is left alone. Only ctrl+y, which is never text, confirms it, and only once the
    /// confirmation has been on screen for half a second; until then the keys are not named, and ctrl+y starts the
    /// half second over.
    #[test]
    fn a_thread_is_deleted_only_by_ctrl_y_once_its_confirmation_has_shown_for_half_a_second() {
        let (app, sent) = confirming(80, 24);
        let asked = settled(&app);
        app.press("ctrl+y");
        app.advance(ARM_AFTER - Duration::from_millis(1));
        let sent_early = deletes(&sent);
        let restarted = settled(&app);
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
        assert!(!restarted.contains("ctrl+y"), "ctrl+y pressed early did not start the moment over:\n{restarted}");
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
        app.press("ctrl+y");
        let sent_after_change = deletes(&sent);
        app.advance(ARM_AFTER);
        app.resize(60, 24);
        let resized = settled(&app);
        app.press("ctrl+y");
        let sent_after_resize = deletes(&sent);
        app.advance(ARM_AFTER);
        app.press("ctrl+y");

        let named = changed.lines().find(|row| row.contains("Delete “")).unwrap_or_default().trim_end();
        assert!(named.ends_with("…”?") && !named.contains('\u{1b}'), "{changed}");
        assert!(named.chars().count() <= 79, "{changed}");
        assert!(sent_after_change.is_empty(), "deleted before the new title had shown for half a second");
        assert!(!resized.contains("ctrl+y"), "{resized}");
        assert!(sent_after_resize.is_empty(), "deleted before the resized confirmation had shown for half a second");
        assert_eq!(deletes(&sent), [4]);
    }

    /// A confirmation that cannot show whole, on a page too short or too narrow for it, never confirms, and does
    /// once the page is large enough for it again, after the half second.
    #[test]
    fn a_confirmation_that_cannot_show_whole_never_confirms() {
        for (width, height) in [(80, 4), (12, 24), (60, 5)] {
            let (app, sent) = confirming(width, height);
            app.advance(ARM_AFTER * 2);
            let frame = settled(&app);
            app.press("ctrl+y");
            app.advance(ARM_AFTER * 2);
            app.press("ctrl+y");
            let sent_small = deletes(&sent);
            app.resize(80, 24);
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
            assert!(frame.contains("Cannot delete it: the daemon cannot be reached"), "{frame}");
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
}
