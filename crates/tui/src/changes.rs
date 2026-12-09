//! A thread's changes since it started, or a turn's, beside it, and the comments the user writes on their lines for the
//! thread's next message.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::companions::{CompanionPane, PaneDrawFacts, PaneSurroundings};
use crate::diff_view::{DiffView, MarkRequest};
use crate::feature::{Answer, Context, Feature, Keyed, Model};
use crate::fit::{columns, cut_end};
use crate::frame::Room;
use crate::keys::{Command, Hint, Reach};
use crate::keys_line::KeysLine;
use crate::theme::Themed;
use lithium_client::comments::{self, Comment};
use lithium_client::daemons::Ticket;
use lithium_client::data::{Item, ItemId, ItemKind, ItemState, Since, Thread, ThreadId};
use lithium_client::link::DROPPED;
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::git::GitResponse;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::iter;

/// Three to write in, inside its border.
const WRITING_ROWS: u16 = 5;

/// The turns that have ended, each by the item that opened it, oldest first.
fn ended_turns(thread: &Thread) -> impl Iterator<Item = ItemId> {
    thread.turns.iter().copied().filter(|turn| Some(*turn) != thread.running_turn)
}

/// What may have changed the thread's files, as T3 Code's workspace mutation id tells it: the calls that have ended,
/// since any call may change files without saying which, and the turns ended, since each end makes a checkpoint and a
/// rewind takes turns away. The calls are counted, where T3 Code names the latest begun of those ended, which stays the
/// same as, of two at once, the one begun first ends last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Mutation {
    calls: usize,
    turns: usize,
}

impl Mutation {
    fn of(thread: &Thread) -> Self {
        let ended =
            |item: &&Item| matches!(item.kind, ItemKind::ToolCall | ItemKind::Setup) && item.state != ItemState::Open;
        Self { calls: thread.items.iter().filter(ended).count(), turns: ended_turns(thread).count() }
    }

    /// Of the thread, then of each thread at work under it in its folder, a subagent's among them, whose calls change
    /// the same files. T3 Code waits for a subagent to end, which leaves a long one's edits unseen until then.
    fn under(model: &Model, at: ThreadAt) -> Option<Vec<(ThreadId, Self)>> {
        let thread = model.thread(at)?;
        let under = model.delegated(at).into_iter().filter_map(|child| {
            let held = model.thread(ThreadAt::new(at.machine, child))?;
            (held.folder == thread.folder).then(|| (child, Self::of(&held)))
        });
        Some(iter::once((at.id, Self::of(&thread))).chain(under).collect())
    }
}

struct Asked {
    ticket: Ticket,
    /// What shows stays until the answer takes its place.
    quietly: bool,
}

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
    /// The latest read.
    asked: Option<Asked>,
    /// As the thread and those under it stood when its changes were last asked for.
    read_at: Option<Vec<(ThreadId, Mutation)>>,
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
            read_at: None,
            room: room.clone(),
        }
    }

    /// Returns the turn chosen if it is still in the thread, which is then asked for.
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

    pub fn unanswered(&mut self, app: &App, why: &str) {
        self.diff.unanswered(app, why);
    }

    /// While lines are marked or a comment is written the change holds still, so that both stay on their lines.
    fn holds_still(&self) -> bool {
        self.writes() || self.diff.marking()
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
    pub fn key(&mut self, app: &App, key: &KeyEvent) -> (bool, Option<ChangesRequest>) {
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

    fn kind(&self) -> Reach {
        Reach::CHANGES
    }

    fn engaged(&mut self, app: &App, around: &mut PaneSurroundings) {
        if let Some(thread) = around.model().shown() {
            self.read(app, thread, false, around);
        }
    }

    fn key(&mut self, app: &App, key: &KeyEvent, around: &mut PaneSurroundings) -> Keyed {
        let (took, asked) = Changes::key(self, app, key);
        match asked {
            Some(ChangesRequest::Back) => around.close(),
            Some(ChangesRequest::Read) => {
                let model = around.model();
                if let Some(thread) = model.shown().filter(|_| model.reachable()) {
                    self.read(app, thread, false, around);
                }
            }
            // The thread shown is the one whose changes show.
            Some(ChangesRequest::Comment(comment)) => {
                let page = around.model().page();
                around.daemons().add_comment(page, comment);
            }
            Some(ChangesRequest::Uncomment(comment)) => {
                let page = around.model().page();
                around.daemons().remove_comment(page, comment);
            }
            None => {}
        }
        Keyed::of(took && !key.matches("ctrl+c"))
    }

    fn point(&mut self, _app: &App, row: RowClick, _around: &mut PaneSurroundings) -> Option<PointerAction> {
        Changes::point(self, row)
    }

    fn draw(&mut self, app: &App, model: &Model, drawing: &PaneDrawFacts) {
        let down = model.down(model.on());
        let others = [Command::Threads, Command::Terminal, Command::NextPane].map(|command| drawing.key(command));
        let comments = comments::of(&model.draft().contexts);
        Changes::draw(self, app, down, model.reachable(), model.has_keys(), others, &comments);
    }

    /// As closing it with its own key does; it reads again once it opens.
    fn released(&mut self, around: &mut PaneSurroundings) {
        self.stop_writing();
        if let Some(asked) = self.asked.take() {
            around.stop_hearing(asked.ticket);
        }
    }

    fn feature(&self) -> Option<&dyn Feature> {
        Some(self)
    }

    fn feature_mut(&mut self) -> Option<&mut dyn Feature> {
        Some(self)
    }
}

impl Feature for Changes {
    /// As T3 Code reads the changes again once something that may have changed the thread's files has ended. A turn's
    /// own changes lie between its checkpoints, and so stay as read. One read waits for the last, so that through a run
    /// of edits each is answered and none overtaken by the next.
    fn refresh(&mut self, app: &App, cx: &mut dyn Context) -> bool {
        let model = cx.model();
        let Some(thread) = self.thread.filter(|thread| model.shown() == Some(*thread) && model.reachable()) else {
            return false;
        };
        if self.asked.is_some() || self.turn.is_some() || self.holds_still() {
            return false;
        }
        let now = Mutation::under(&model, thread);
        if now.is_some() && now != self.read_at {
            self.read(app, thread, true, cx);
        }
        false
    }

    /// Only the latest read's answer is taken.
    fn heard(&mut self, app: &App, ticket: Ticket, _machine: Machine, answer: Answer, _: &mut dyn Context) {
        let Some(asked) = self.asked.take_if(|asked| asked.ticket == ticket) else { return };
        let said = match answer {
            Answer::Response(Response::Git(GitResponse::Diff(said))) => said,
            Answer::Response(_) => return,
            Answer::Dropped => {
                // What shows stays, and is read again once the link is back.
                if asked.quietly {
                    self.read_at = None;
                }
                return self.unanswered(app, DROPPED);
            }
        };
        if asked.quietly {
            // Lines marked since it was asked stay under their mark, and the changes are read once they are let go.
            if self.holds_still() {
                self.read_at = None;
                return;
            }
            self.diff.read(true);
        }
        self.diff.answered(app, said.as_ref().map_err(String::as_str));
    }
}

impl Changes {
    /// `quietly` for the changes of the thread shown since it started, read again as they show.
    fn read(&mut self, app: &App, thread: ThreadAt, quietly: bool, cx: &mut dyn Context) {
        let model = cx.model();
        self.read_at = Mutation::under(&model, thread);
        let turns = model.thread(thread).map(|shown| ended_turns(&shown).collect()).unwrap_or_default();
        let turn = if quietly {
            self.turns = turns;
            None
        } else {
            self.reading(thread, turns)
        };
        // The daemon answers only the latest, so an earlier read is no longer waited on.
        if let Some(replaced) = self.asked.take() {
            cx.stop_hearing(replaced.ticket);
        }
        self.asked = cx.daemons().diff_thread(thread, turn).ok().map(|ticket| Asked { ticket, quietly });
        match &self.asked {
            Some(asked) => cx.hear(asked.ticket),
            None => self.unanswered(app, DROPPED),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use lithium_protocol::request;
    use lithium_protocol::{
        Change, ClientMessage, Contents, Cut, DaemonLine, Diff, Failure, FileDiff, Lines, RequestId, ThreadId,
    };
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
        answer(&app, said);
        (app, sent)
    }

    fn asked() -> RequestId {
        request_of(|message| matches!(message, ClientMessage::Diff(request::Diff { .. })))
    }

    fn answer(app: &TestApp, said: Result<Diff, &str>) -> String {
        answer_to(app, asked(), said)
    }

    fn answer_to(app: &TestApp, request: RequestId, said: Result<Diff, &str>) -> String {
        app.proxy().send(lithium_testing::reply(request, said.map_err(Failure::failed))).unwrap();
        settled(app)
    }

    #[test]
    fn ctrl_o_asks_for_the_threads_changes_and_closing_them_keeps_what_was_typed() {
        let (app, sent) = showing(COVERED, 24, earlier());
        app.type_text("Half typed");
        settled(&app);
        app.press("alt+c");
        answer(&app, Ok(changed()));
        app.press("escape");
        let back = settled(&app);
        app.press("alt+c");
        app.press("alt+c");
        let again = settled(&app);

        let asked: Vec<ThreadId> = sent
            .borrow()
            .iter()
            .filter_map(|message| match message {
                ClientMessage::Diff(request::Diff { thread, .. }) => Some(*thread),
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
        let (app, _) = showing(COVERED, 24, earlier());
        app.press("alt+c");
        let first = asked();
        app.press("r");
        let mut older = changed();
        older.files.truncate(1);
        let after_older = answer_to(&app, first, Ok(older));
        let after_newer = answer(&app, Ok(changed()));
        let late = answer_to(&app, first, Err("Git cannot tell what changed"));

        assert!(!after_older.contains("lib.rs"), "the answer to an older request showed:\n{after_older}");
        assert!(after_newer.contains("logo.png"), "{after_newer}");
        assert_eq!(late, after_newer);
    }

    #[test]
    fn the_file_chosen_stays_chosen_by_its_path_when_the_changes_are_read_again() {
        let (app, _) = shown(COVERED, 24, Ok(changed()));
        app.press("tab");
        app.press("r");
        let mut more = changed();
        more.files.insert(0, file("a-new-file.txt", Change::Untracked, Some((1, 0)), hunks("@@ -0,0 +1 @@\n+new\n")));
        let again = answer(&app, Ok(more));
        app.press("r");
        let mut fewer = changed();
        fewer.files.remove(1);
        let gone = answer(&app, Ok(fewer));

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
        app.proxy().send(thread_given(earlier())).unwrap();
        settled(&app);
        app.press("r");

        assert!(lost.contains("dropped before it answered"), "{lost}");
        assert_eq!(sent_while_down, 1);
        assert!(matches!(sent.borrow().last(), Some(ClientMessage::Diff(request::Diff { thread: THREAD, .. }))));
    }

    fn call(item: u64, ended: bool) -> ThreadSaid {
        use lithium_protocol::{ItemKind, ThreadEvent};
        let (item, at) = (ItemId(item), None);
        event(match ended {
            false => ThreadEvent::ItemStarted { item, kind: ItemKind::ToolCall, text: "Edit notes.txt".to_owned(), at },
            true => ThreadEvent::ItemCompleted { item, at },
        })
    }

    fn with_a_new_file() -> Diff {
        let mut more = changed();
        more.files.insert(0, file("a-new-file.txt", Change::Untracked, Some((1, 0)), hunks("@@ -0,0 +1 @@\n+new\n")));
        more
    }

    #[test]
    fn the_changes_follow_the_agents_calls_as_they_end_and_show_until_the_answer_takes_their_place() {
        let (app, _) = shown(COVERED, 24, Ok(changed()));
        app.press("tab");
        // Two at once, and the one begun last ends first.
        app.proxy().send(call(40, false)).unwrap();
        app.proxy().send(call(41, false)).unwrap();
        app.proxy().send(call(41, true)).unwrap();
        let waiting = settled(&app);
        let first = asked();
        answer(&app, Ok(changed()));
        app.proxy().send(call(40, true)).unwrap();
        settled(&app);
        let second = asked();
        let answered = answer(&app, Ok(with_a_new_file()));

        assert!(waiting.contains("› ? notes.txt") && !waiting.contains("Reading"), "{waiting}");
        assert_ne!(first, second);
        assert!(answered.contains("a-new-file.txt") && answered.contains("› ? notes.txt"), "{answered}");
    }

    #[test]
    fn lines_marked_keep_the_changes_they_were_marked_in_until_they_are_let_go() {
        let (app, _) = shown(COVERED, 24, Ok(changed()));
        app.proxy().send(call(40, false)).unwrap();
        app.proxy().send(call(40, true)).unwrap();
        settled(&app);
        app.press("c");
        let marked = answer(&app, Ok(with_a_new_file()));
        app.press("escape");
        settled(&app);
        let let_go = answer(&app, Ok(with_a_new_file()));

        assert!(!marked.contains("a-new-file.txt"), "{marked}");
        assert!(let_go.contains("a-new-file.txt"), "{let_go}");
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

    /// Decoded as the link decodes it, which is part of what is measured.
    fn reply_to_asked(line: &str) -> DaemonLine {
        let Ok(DaemonLine::Reply(mut replied)) = lithium_protocol::decode(line.trim_end()) else { unreachable!() };
        replied.request = asked();
        DaemonLine::Reply(replied)
    }

    fn measure_changes(files: usize) {
        use std::time::{Duration, Instant};
        let (app, _) = showing(COVERED, 40, earlier());
        let diff = five_thousand_lines(files);
        let line = lithium_protocol::encode(&lithium_testing::reply(RequestId(0), Ok(diff)));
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
                app.proxy().send(reply_to_asked(&line)).unwrap();
            }));
            app.press("escape");
            settled(&app);
        }
        app.press("alt+c");
        app.proxy().send(reply_to_asked(&line)).unwrap();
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
