//! The list of the daemon's threads, under each folder: where each stands, what it is about, its branch, and its
//! agent.
//!
//! The list is drawn from the daemon's summaries alone, as it last told them, and only the rows that fit are given
//! widgets, so a list of hundreds costs what a screenful does.

use crate::fit::{
    columns, cut_end, cut_start, fitted, folder_as_shown, one_line, shown_reason, wrapped, wrapped_within,
};
use nullcode_protocol::{Head, ThreadId, ThreadState, ThreadSummary};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::style::Span;
use std::collections::HashMap;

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
}

pub struct List {
    pub view: View,
    title: Text,
    status: Text,
    rows: View,
    /// Why the daemon would not open the thread chosen, until the next key.
    refusal: Option<String>,
    notice: Text,
    keys: Text,
    threads: HashMap<ThreadId, ThreadSummary>,
    /// The thread chosen, which enter opens.
    cursor: Option<ThreadId>,
    /// The first of the list's rows shown.
    top: usize,
    home: Option<String>,
    theme: Theme,
}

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
const KEYS: &[&str] = &["enter open", "n new thread", "esc back", "↑↓ choose", "ctrl+c quit"];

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
        let threads = HashMap::new();
        Self { view, title, status, rows, refusal: None, notice, keys, threads, cursor: None, top: 0, home, theme }
    }

    /// Replaces every summary with `threads`.
    pub fn replace(&mut self, threads: Vec<ThreadSummary>) {
        self.threads = threads.into_iter().map(|thread| (thread.id, thread)).collect();
    }

    /// Takes `thread`'s summary in place of any the list holds.
    pub fn update(&mut self, thread: ThreadSummary) {
        self.threads.insert(thread.id, thread);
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
    }

    /// Says, until the next key, why the daemon would not open the thread chosen: `reason`, from outside, as
    /// [`shown_reason`] shows it, so that nothing in it reaches past it.
    pub fn refuse(&mut self, app: &App, reason: &str) {
        self.refusal = Some(format!("Cannot open it: {}", shown_reason(app, reason)));
    }

    /// Acts on `key`, and says what the user chose by it, if anything. `here` is the folder and agent of the thread
    /// the screen shows, for a new thread when the list has none to take them from.
    pub fn key(&mut self, app: &App, key: &KeyEvent, here: (&str, Option<&str>)) -> Option<Chosen> {
        let room = self.room(app);
        self.refusal = None;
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
        None
    }

    /// Moves the cursor `by` threads, down for more, and no further than the first or the last.
    fn step(&mut self, by: isize) {
        let rows = rows(&self.threads);
        let threads: Vec<ThreadId> = rows
            .iter()
            .filter_map(|row| match row {
                Row::Thread(thread) => Some(thread.id),
                Row::Folder(_) => None,
            })
            .collect();
        let Some(last) = threads.len().checked_sub(1) else { return };
        let at = self.cursor.and_then(|cursor| threads.iter().position(|id| *id == cursor)).unwrap_or(0);
        self.cursor = Some(threads[at.saturating_add_signed(by).min(last)]);
    }

    /// How many rows of the list's threads fit: all the page's but the bar's, the keys', and a refusal's, and none
    /// on a page too narrow to mark the thread chosen.
    fn room(&self, app: &App) -> usize {
        let (width, height) = app.size();
        if width < 3 {
            return 0;
        }
        usize::from(height).saturating_sub(2 + self.refusal_rows(app))
    }

    /// The rows a refusal takes: as many as its reason needs, of all but the bar's and the keys'.
    fn refusal_rows(&self, app: &App) -> usize {
        let (width, height) = app.size();
        let lines = self.refusal.as_deref().map_or(0, |refusal| wrapped(app, refusal, inside(width)).len());
        lines.min(usize::from(height).saturating_sub(2))
    }

    /// Draws the list as it stands, from the row that keeps the cursor in view, with the word for the link to the
    /// daemon while it is `down`.
    pub fn draw(&mut self, app: &App, down: Option<&str>) {
        if self.cursor.is_none_or(|cursor| !self.threads.contains_key(&cursor)) {
            self.cursor = None;
            self.step(0);
        }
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
        let refusal = self.refusal.as_deref().unwrap_or_default();
        let refusal = wrapped_within(app, refusal, inside, self.refusal_rows(app));
        self.notice.visible(!refusal.is_empty());
        self.notice.set_text(refusal.join("\n"));
        self.keys.set_text(fitted(app, KEYS, usize::from(width)));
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
    use nullcode_protocol::{ClientMessage, DaemonMessage, Head};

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
            "enter open · n new thread · esc back · ↑↓ choose · ctrl+c quit",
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
