//! A thread's changes since it started, or a turn's, beside it, and the comments the user writes on their lines for the
//! thread's next message.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::companions::{self, CompanionPane, PaneDrawFacts, PaneOutcome, PaneSurroundings};
use crate::diff_view::{DiffView, MarkRequest};
use crate::fit::{columns, cut_end};
use crate::frame::Room;
use crate::keys::{Command, Hint};
use crate::keys_line::KeysLine;
use crate::panes::Companion;
use crate::theme::Themed;
use lithium_client::comments::{self, Comment};
use lithium_client::daemons::Ticket;
use lithium_client::link::DROPPED;
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::request::Request;
use lithium_protocol::{DaemonMessage, Diff, ItemId, Since};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;

/// Three to write in, inside its border.
const WRITING_ROWS: u16 = 5;

#[derive(Debug, PartialEq, Eq)]
pub enum ChangesRequest {
    Back,
    Read,
    Comment(Comment),
    Uncomment(Comment),
}

pub struct Changes {
    pub view: View,
    bar: View,
    title: Text,
    status: Text,
    diff: DiffView,
    /// Where a comment on the lines marked is written.
    writing: View,
    comment: Textarea,
    keys: Text,
    pub named: KeysLine,
    thread: Option<ThreadAt>,
    /// By the item that opened each, the oldest first.
    turns: Vec<ItemId>,
    turn: Option<ItemId>,
    asked: Option<Ticket>,
    room: Room,
}

impl Changes {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").bold().wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let bar = View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).child(&title).child(&status);
        let diff = DiffView::new(app, room, &named, clicks).marks_lines();
        // Enter is the pane's, which adds the comment, as Enter sends a message.
        let comment =
            Textarea::new(app).bind("shift+enter", EditorAction::Newline).bind("alt+enter", EditorAction::Newline);
        comment.placeholder("Add a comment…");
        let writing = View::new(app)
            .border(BorderStyle::Rounded)
            .padding_x(1)
            .height(WRITING_ROWS)
            .shrink(0.0)
            .child(&comment)
            .visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let view = View::new(app).column().grow(1.0).child(&bar).child(&diff.view).child(&writing).child(&keys);
        view.visible(false);
        named.clicked_in(&keys);
        Self {
            view,
            bar,
            title,
            status,
            diff,
            writing,
            comment,
            keys,
            named,
            thread: None,
            turns: Vec::new(),
            turn: None,
            asked: None,
            room: room.clone(),
        }
    }

    /// Returns the turn chosen if it is still in the thread; what is asked is then [`Changes::asking`].
    pub fn reading(&mut self, thread: ThreadAt, turns: Vec<ItemId>) -> Option<ItemId> {
        let same = self.thread == Some(thread);
        if !same {
            self.turn = None;
        }
        // What it was written on is marked no longer.
        self.stop_writing();
        self.diff.read(same);
        self.turn = self.turn.filter(|turn| turns.contains(turn));
        self.turns = turns;
        self.thread = Some(thread);
        self.turn
    }

    /// `None` for a read the daemon could not be sent.
    pub fn asking(&mut self, ticket: Option<Ticket>) {
        self.asked = ticket;
    }

    /// Returns whether it was taken: only the latest request's first answer is.
    pub fn answered(&mut self, app: &App, ticket: Ticket, said: Result<&Diff, &str>) -> bool {
        Some(ticket) == self.asked && self.diff.answered(app, said)
    }

    pub fn unanswered(&mut self, app: &App, why: &str) {
        self.diff.unanswered(app, why);
    }

    /// Whether a comment is written where it can be seen, which a pane not shown is not.
    pub fn writes(&self) -> bool {
        self.writing.is_shown()
    }

    /// The comment being written, if any, is discarded.
    pub fn stop_writing(&mut self) {
        self.writing.visible(false);
        self.comment.set_text("");
        self.diff.leave_below(0);
    }

    /// Says whether it took the key: one it does not, while a comment is written, is the comment's to type.
    pub fn key(&mut self, app: &App, key: &KeyEvent, back: bool) -> (bool, Option<ChangesRequest>) {
        if back {
            self.stop_writing();
            return (true, Some(ChangesRequest::Back));
        }
        if self.writes() {
            return self.write_key(key);
        }
        if key.matches("escape") && self.diff.marking() {
            self.diff.stop_marking();
            return (true, None);
        }
        if key.matches("escape") {
            return (true, Some(ChangesRequest::Back));
        }
        match self.diff.mark_key(app, key) {
            Some(Some(MarkRequest::Write)) => {
                self.writing.visible(true);
                self.diff.leave_below(usize::from(WRITING_ROWS));
                self.comment.focus();
                return (true, None);
            }
            Some(Some(MarkRequest::Remove(comment))) => return (true, Some(ChangesRequest::Uncomment(comment))),
            Some(None) => return (true, None),
            None => {}
        }
        (true, self.move_key(app, key))
    }

    fn write_key(&mut self, key: &KeyEvent) -> (bool, Option<ChangesRequest>) {
        if key.matches("escape") {
            self.stop_writing();
            return (true, None);
        }
        if !key.matches("enter") {
            return (false, None);
        }
        let text = self.comment.text();
        let Some(comment) =
            Some(text.trim()).filter(|text| !text.is_empty()).and_then(|text| self.diff.comment(&self.section(), text))
        else {
            return (true, None);
        };
        self.stop_writing();
        self.diff.stop_marking();
        (true, Some(ChangesRequest::Comment(comment)))
    }

    fn move_key(&mut self, app: &App, key: &KeyEvent) -> Option<ChangesRequest> {
        if key.matches("r") {
            return Some(ChangesRequest::Read);
        }
        if key.matches("left") || key.matches("right") {
            let at = self.turn.and_then(|turn| self.turns.iter().position(|opened| *opened == turn));
            let chosen = match (key.matches("left"), at) {
                (true, None) => self.turns.last().copied(),
                (true, Some(at)) => Some(self.turns[at.saturating_sub(1)]),
                (false, Some(at)) => self.turns.get(at + 1).copied(),
                (false, None) => None,
            };
            if chosen == self.turn {
                return None;
            }
            self.turn = chosen;
            self.diff.forget();
            return Some(ChangesRequest::Read);
        }
        self.diff.key(app, key);
        None
    }

    /// While a comment is written the change holds still, so that the comment stays on the lines it is written on.
    pub fn point(&mut self, row: RowClick) -> Option<PointerAction> {
        if self.writes() {
            return None;
        }
        self.diff.point(row)
    }

    /// Those of `comments` on the changes shown show under their lines.
    pub fn draw(
        &mut self,
        app: &App,
        down: Option<&str>,
        reachable: bool,
        lit: bool,
        others: [Option<Hint>; 3],
        comments: &[Comment],
    ) {
        let theme = app.theme();
        let section = self.section();
        self.diff.show_comments(comments.iter().filter(|comment| comment.section == section).cloned().collect());
        self.writing.border_color(theme.border);
        self.comment.in_theme(&theme);
        if self.writes() {
            let on = self.diff.marked_label().unwrap_or_default();
            // The title's words and the border's corners and spaces either side of it.
            let room = usize::from(self.room.width()).saturating_sub(columns(app, "Comment on ") + 4);
            self.writing.title(format!("Comment on {}", cut_end(app, &on, room)));
            // The keys come back to it from elsewhere.
            if lit && !self.comment.is_focused() {
                self.comment.focus();
            }
        }
        let (fill, words) = if lit { (theme.highlight_bg, theme.highlight_fg) } else { (theme.surface, theme.muted) };
        self.bar.bg(fill);
        self.title.fg(words);
        self.status.fg(words);
        self.keys.fg(theme.muted);
        let width = self.room.width();
        let inside = usize::from(width).saturating_sub(2);
        let title = match self.diff.since() {
            None => "Changes".to_owned(),
            Some(Since::Started(commit)) => format!("Changes since the thread started, at {commit}"),
            Some(Since::Now(commit)) => format!("Changes since {commit}"),
            Some(Since::Turn(turn)) => format!("Changes in {}", self.turn_name(*turn)),
            Some(Since::PullRequest) => "The pull request's changes".to_owned(),
        };
        let status = down.map_or_else(|| self.diff.status(), str::to_owned);
        let status = cut_end(app, &status, inside);
        let room = inside.saturating_sub(columns(app, &status) + usize::from(!status.is_empty()));
        self.title.set_text(cut_end(app, &title, room));
        self.status.set_text(status);
        let [threads, terminal, panes] = others;
        let turns = !self.turns.is_empty();
        let (writes, marking) = (self.writes(), self.diff.marking());
        let keys = self.diff.keys_line(app, |own| {
            if writes {
                let keys =
                    [Hint::own("enter", "comment"), Hint::own("shift+enter", "new line"), Hint::own("esc", "cancel")];
                return keys.into_iter().chain(panes.clone()).collect();
            }
            let keys = [
                Some(Hint::own("esc", if marking { "done" } else { "close" })),
                own.file,
                own.way,
                turns.then_some(Hint::own("←→", "turn")),
                own.scroll,
            ];
            let rest = [
                reachable.then_some(Hint::own("r", "read again")),
                threads.clone(),
                Some(Hint::own("ctrl+c", "quit")),
                terminal.clone().filter(|_| reachable),
                panes.clone(),
            ];
            keys.into_iter().flatten().chain(own.marking).chain(rest.into_iter().flatten()).collect()
        });
        self.keys.set_text(keys);
        self.diff.draw(app);
    }

    /// What the changes are of, for a comment on them: a turn by its number, which stays as turns are added.
    fn section(&self) -> String {
        match self.diff.since() {
            None | Some(Since::PullRequest) => String::new(),
            Some(Since::Started(commit)) => format!("Changes since the thread started, at {commit}"),
            Some(Since::Now(commit)) => format!("Changes since {commit}"),
            Some(Since::Turn(turn)) => match self.turns.iter().position(|opened| opened == turn) {
                Some(at) => format!("Changes in turn {}", at + 1),
                None => "Changes in a turn".to_owned(),
            },
        }
    }

    fn turn_name(&self, turn: ItemId) -> String {
        match self.turns.iter().position(|opened| *opened == turn) {
            Some(at) if at + 1 == self.turns.len() => "the latest turn".to_owned(),
            Some(at) => format!("turn {}", at + 1),
            None => "a turn".to_owned(),
        }
    }
}

impl CompanionPane for Changes {
    fn view(&self) -> &View {
        &self.view
    }

    fn room(&self) -> &Room {
        &self.room
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in the changes", self.named.all())
    }

    fn opened_by(&self) -> Option<Command> {
        Some(Command::Changes)
    }

    fn commands(&self) -> Vec<Command> {
        companions::commands(self.opened_by(), &[Command::Threads, Command::Terminal])
    }

    fn engaged(&mut self, app: &App, around: &PaneSurroundings) {
        if let Some(thread) = around.shown_id() {
            self.read(app, thread, around);
        }
    }

    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut PaneSurroundings) -> (bool, PaneOutcome) {
        let (took, asked) = Changes::key(self, app, key, back);
        let done = match asked {
            Some(ChangesRequest::Back) => PaneOutcome::Close,
            Some(ChangesRequest::Read) => {
                if let Some(thread) = around.shown_id().filter(|_| around.reachable()) {
                    self.read(app, thread, around);
                }
                PaneOutcome::DrawAll
            }
            // The thread shown is the one whose changes show.
            Some(ChangesRequest::Comment(comment)) => PaneOutcome::Comment(comment),
            Some(ChangesRequest::Uncomment(comment)) => PaneOutcome::Uncomment(comment),
            None => PaneOutcome::DrawAll,
        };
        (took && !key.matches("ctrl+c"), done)
    }

    fn point(
        &mut self,
        _app: &App,
        row: RowClick,
        _around: &mut PaneSurroundings,
    ) -> (Option<PointerAction>, PaneOutcome) {
        (Changes::point(self, row), PaneOutcome::Nothing)
    }

    fn receive(
        &mut self,
        app: &App,
        _machine: Machine,
        ticket: Ticket,
        message: &DaemonMessage,
        around: &PaneSurroundings,
    ) -> Option<PaneOutcome> {
        let said = match message {
            DaemonMessage::Diff { diff, .. } => Ok(diff),
            DaemonMessage::NoDiff { reason, .. } => Err(reason.as_str()),
            _ => return None,
        };
        let open = around.panes.shows(Companion::Changes);
        Some(if self.answered(app, ticket, said) && open { PaneOutcome::DrawAll } else { PaneOutcome::Nothing })
    }

    fn draw(&mut self, app: &App, around: &PaneSurroundings, drawing: &PaneDrawFacts) {
        let down = around.down(around.on);
        let others = [Command::Threads, Command::Terminal, Command::NextPane].map(|command| drawing.key(command));
        let lit = around.has_keys(Companion::Changes);
        Changes::draw(self, app, down, around.reachable(), lit, others, &comments::of(around.contexts));
    }

    /// As closing it with its own key does.
    fn released(&mut self, _around: &PaneSurroundings) -> PaneOutcome {
        self.stop_writing();
        PaneOutcome::Nothing
    }

    fn disconnected(&mut self, app: &App, _around: &PaneSurroundings) {
        self.unanswered(app, DROPPED);
    }
}

impl Changes {
    fn read(&mut self, app: &App, thread: ThreadAt, around: &PaneSurroundings) {
        let turns = match around.thread() {
            Some(shown) => shown.turns.iter().copied().filter(|turn| Some(*turn) != shown.running_turn).collect(),
            None => Vec::new(),
        };
        let turn = self.reading(thread, turns);
        let ticket = around.daemons.request(thread.machine, Request::Diff { thread: thread.id, turn });
        self.asking(ticket);
        if ticket.is_none() {
            self.unanswered(app, DROPPED);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use lithium_protocol::{Change, ClientMessage, Contents, Cut, DaemonMessage, FileDiff, Lines, ThreadId};
    use opentui::testing::TestApp;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn file(path: &str, change: Change, lines: Option<(u64, u64)>, contents: Contents) -> FileDiff {
        let lines = lines.map(|(added, removed)| Lines { added, removed });
        FileDiff { path: path.to_owned(), from: None, change, lines, contents }
    }

    fn hunks(text: &str) -> Contents {
        Contents::Hunks(text.to_owned())
    }

    const LIB: &str = "@@ -1,4 +1,5 @@\n use std::io;\n-fn main() {}\n+fn main() {\n+    run();\n+}\n \n fn run() {}\n";

    fn changed() -> Diff {
        Diff {
            since: Since::Started("abc1234".to_owned()),
            files: vec![
                file("crates/daemon/src/lib.rs", Change::Modified, Some((3, 1)), hunks(LIB)),
                file("notes.txt", Change::Untracked, Some((2, 0)), hunks("@@ -0,0 +1,2 @@\n+one\n+two\n")),
                file("logo.png", Change::Added, None, Contents::Binary),
            ],
            cut: vec![],
        }
    }

    fn shown(width: u16, height: u16, said: Result<Diff, &str>) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = showing(width, height, earlier());
        app.press("alt+c");
        answer(&app, &sent, said);
        (app, sent)
    }

    fn asked(sent: &RefCell<Vec<ClientMessage>>) -> u64 {
        let request = sent.borrow().iter().rev().find_map(|message| match message {
            ClientMessage::Diff { request, .. } => Some(*request),
            _ => None,
        });
        request.expect("the changes were asked for")
    }

    fn answer(app: &TestApp, sent: &RefCell<Vec<ClientMessage>>, said: Result<Diff, &str>) -> String {
        answer_to(app, asked(sent), said)
    }

    fn answer_to(app: &TestApp, request: u64, said: Result<Diff, &str>) -> String {
        let answer = match said {
            Ok(diff) => DaemonMessage::Diff { thread: THREAD, request, diff },
            Err(reason) => DaemonMessage::NoDiff { thread: THREAD, request, reason: reason.to_owned() },
        };
        app.proxy().send(answer).unwrap();
        settled(app)
    }

    #[test]
    fn ctrl_o_asks_for_the_threads_changes_and_closing_them_keeps_what_was_typed() {
        let (app, sent) = showing(COVERED, 24, earlier());
        app.type_text("Half typed");
        settled(&app);
        app.press("alt+c");
        answer(&app, &sent, Ok(changed()));
        app.press("escape");
        let back = settled(&app);
        app.press("alt+c");
        app.press("alt+c");
        let again = settled(&app);

        let asked: Vec<ThreadId> = sent
            .borrow()
            .iter()
            .filter_map(|message| match message {
                ClientMessage::Diff { thread, .. } => Some(*thread),
                _ => None,
            })
            .collect();
        assert_eq!(asked, [THREAD, THREAD]);
        assert!(back.contains("Earlier answer") && back.contains("Half typed"), "{back}");
        assert!(again.contains("Earlier answer") && again.contains("Half typed"), "{again}");
    }

    #[test]
    fn a_line_shows_cleaned_and_a_long_line_goes_on_in_the_rows_after_it() {
        let long = "#".repeat(150);
        let hunk = format!("@@ -1 +1,2 @@\n-\x1b[31mred\x1b[0m\tend\n+{long}\n+\x1b]0;title\x07after\n");
        let diff = Diff {
            since: Since::Started("abc1234".to_owned()),
            files: vec![file("a.py", Change::Modified, Some((2, 1)), hunks(&hunk))],
            cut: vec![],
        };
        let (app, _) = shown(COVERED, 24, Ok(diff));
        let frame = settled(&app);

        assert!(frame.contains("red") && frame.contains("end") && frame.contains("after"), "{frame}");
        assert!(!frame.contains('\x1b') && !frame.contains('\t') && !frame.contains("title"), "{frame}");
        assert_eq!(frame.matches('#').count(), 150, "{frame}");
    }

    #[test]
    fn the_view_says_what_it_cannot_show_and_why() {
        let nothing = Diff { since: Since::Started("abc1234".to_owned()), files: vec![], cut: vec![] };
        let (app, _) = shown(COVERED, 24, Ok(nothing));
        let unchanged = settled(&app);
        let (app, _) = shown(COVERED, 24, Err("not a git repository"));
        let refused = settled(&app);
        let mut cut = changed();
        cut.since = Since::Now("def5678".to_owned());
        cut.files[2].contents = Contents::Unread;
        cut.cut = vec![Cut::Long { bytes: 4 * 1024 * 1024, every_file: true }, Cut::Untracked { listed: 1000 }];
        let (app, _) = shown(COVERED, 24, Ok(cut));
        let noted = settled(&app);

        assert!(unchanged.contains("Nothing has changed"), "{unchanged}");
        assert!(refused.contains("not a git repository"), "{refused}");
        for said in ["no record of the commit it started at", "longer than the 4 MiB", "Only the first 1000 files"] {
            assert!(noted.contains(said), "{said:?} is not said:\n{noted}");
        }
    }

    #[test]
    fn a_note_that_says_the_changes_are_not_all_shown_keeps_a_line_on_any_page() {
        let mut cut = changed();
        cut.since = Since::Now("def5678".to_owned());
        cut.cut = vec![Cut::Long { bytes: 4 * 1024 * 1024, every_file: true }, Cut::Untracked { listed: 1000 }];
        let (app, _) = shown(60, 9, Ok(cut));
        let short = settled(&app);

        for opening in ["This thread has no record", "The changes are longer", "Only the first 1000 files"] {
            assert!(short.contains(opening), "{opening:?} is not said:\n{short}");
        }
    }

    #[test]
    fn only_the_answer_to_the_latest_request_shows() {
        let (app, sent) = showing(COVERED, 24, earlier());
        app.press("alt+c");
        let first = asked(&sent);
        app.press("r");
        let mut older = changed();
        older.files.truncate(1);
        let after_older = answer_to(&app, first, Ok(older));
        let after_newer = answer(&app, &sent, Ok(changed()));
        let late = answer_to(&app, first, Err("Git cannot tell what changed"));

        assert!(!after_older.contains("lib.rs"), "the answer to an older request showed:\n{after_older}");
        assert!(after_newer.contains("logo.png"), "{after_newer}");
        assert_eq!(late, after_newer);
    }

    #[test]
    fn the_file_chosen_stays_chosen_by_its_path_when_the_changes_are_read_again() {
        let (app, sent) = shown(COVERED, 24, Ok(changed()));
        app.press("tab");
        app.press("r");
        let mut more = changed();
        more.files.insert(0, file("a-new-file.txt", Change::Untracked, Some((1, 0)), hunks("@@ -0,0 +1 @@\n+new\n")));
        let again = answer(&app, &sent, Ok(more));
        app.press("r");
        let mut fewer = changed();
        fewer.files.remove(1);
        let gone = answer(&app, &sent, Ok(fewer));

        assert!(again.contains("› ? notes.txt"), "{again}");
        assert!(gone.contains("› A logo.png"), "{gone}");
    }

    #[test]
    fn an_answer_the_link_lost_says_so_and_r_reads_again_once_it_is_back() {
        let (app, sent) = showing(COVERED, 24, earlier());
        app.press("alt+c");
        settled(&app);
        app.proxy().send(lithium_client::link::Disconnected { retrying: true, ..dropped() }).unwrap();
        let lost = settled(&app);
        app.press("r");
        let sent_while_down = sent.borrow().len();
        app.proxy().send(lithium_client::link::Reconnected).unwrap();
        app.proxy().send(DaemonMessage::Opened { thread: earlier() }).unwrap();
        settled(&app);
        app.press("r");

        assert!(lost.contains("dropped before it answered"), "{lost}");
        assert_eq!(sent_while_down, 1);
        assert!(matches!(sent.borrow().last(), Some(ClientMessage::Diff { thread: THREAD, .. })));
    }

    fn five_thousand_lines(files: usize) -> Diff {
        let each = 5000 / files / 2;
        let files = (0..files)
            .map(|number| {
                let mut hunk = format!("@@ -1,{0} +1,{0} @@ fn measured() {{\n", 10 + each);
                for line in 0..10 {
                    hunk += &format!(" let kept_{line} = compute(kept_{line}, \"a line that stays as it was\");\n");
                }
                for line in 0..each {
                    hunk += &format!("-    let value_{line} = old_function(argument_{line}, \"what was there\");\n");
                }
                for line in 0..each {
                    hunk += &format!("+    let value_{line} = new_function(argument_{line}, \"what is there now\");\n");
                }
                let (path, lines) =
                    (format!("crates/measured/src/file_{number:02}.rs"), Some((each as u64, each as u64)));
                file(&path, Change::Modified, lines, hunks(&hunk))
            })
            .collect();
        Diff { since: Since::Started("abc1234".to_owned()), files, cut: vec![] }
    }

    /// `bin/measure` runs it, in release.
    #[test]
    #[ignore = "a measurement, which bin/measure runs"]
    fn measure_the_time_to_show_and_scroll_the_changes() {
        for files in [50, 1] {
            measure_changes(files);
        }
    }

    fn measure_changes(files: usize) {
        use std::time::{Duration, Instant};
        let (app, sent) = showing(COVERED, 40, earlier());
        let diff = five_thousand_lines(files);
        let line = lithium_protocol::encode(&DaemonMessage::Diff { thread: THREAD, request: 0, diff });
        let line = String::from_utf8(line).unwrap();
        let timed = |act: &dyn Fn()| {
            let start = Instant::now();
            act();
            settled(&app);
            start.elapsed()
        };
        let report = |what: &str, mut times: Vec<Duration>| {
            times.sort();
            let median = times[times.len() / 2];
            let worst = times[times.len() - 1];
            println!("  {what:<40} {:>4} times, median {median:>10.2?}, worst {worst:>10.2?}", times.len());
        };
        let mut opening = Vec::new();
        for _ in 0..20 {
            opening.push(timed(&|| {
                app.press("alt+c");
                let mut message: DaemonMessage = lithium_protocol::decode(line.trim_end()).unwrap();
                if let DaemonMessage::Diff { request, .. } = &mut message {
                    *request = asked(&sent);
                }
                app.proxy().send(message).unwrap();
            }));
            app.press("escape");
            settled(&app);
        }
        app.press("alt+c");
        app.proxy().send(lithium_protocol::decode::<DaemonMessage>(line.trim_end()).unwrap()).unwrap();
        settled(&app);
        let across = if files == 1 { "in one file".to_owned() } else { format!("across {files} files") };
        println!("The interface, for 5,000 lines changed {across}, an answer of {} bytes:", line.len());
        report("alt+c to the first screen", opening);
        for (what, key, times) in [
            ("down, a row", "down", 200),
            ("page down", "pagedown", 50),
            ("up, a row", "up", 200),
            ("end, the last row", "end", 20),
            ("tab, the next file", "tab", files - 1),
            ("shift+tab, the file before", "shift+tab", files - 1),
            ("s, side by side or one column", "s", 20),
        ] {
            if times > 0 {
                report(what, (0..times).map(|_| timed(&|| app.press(key))).collect());
            }
        }
    }
}
