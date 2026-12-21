//! A thread's changes since it started, or a turn's, as the changes pane shows them in every app, and the comments the
//! user writes on their lines for the thread's next message: which turn's are read and when they are read again, what
//! each of the pane's keys does, and what its bar and keys line say. The diff it shows is a [`DiffState`]; the
//! comment's text is in the app's own field.

use crate::comments::Comment;
use crate::data::{Item, ItemId, ItemKind, ItemState, Since, Thread, ThreadId};
use crate::diff::{DiffState, MarkRequest, Moved, Scrolled, pressed};
use crate::keys::{Hint, Press};
use crate::machine::ThreadAt;
use std::iter;
use std::sync::Arc;

/// The turns that have ended, each by the item that opened it, oldest first.
pub fn ended_turns(thread: &Thread) -> Vec<ItemId> {
    thread.turns.iter().copied().filter(|turn| Some(*turn) != thread.running_turn).collect()
}

/// What may have changed the thread's files, as T3 Code's workspace mutation id tells it: the calls that have ended,
/// since any call may change files without saying which, and the turns ended, since each end makes a checkpoint and a
/// rewind takes turns away. The calls are counted, where T3 Code names the latest begun of those ended, which stays the
/// same as, of two at once, the one begun first ends last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mutation {
    calls: usize,
    turns: usize,
}

/// Of the thread, then of each thread at work under it in its folder.
pub type Mutations = Vec<(ThreadId, Mutation)>;

impl Mutation {
    fn of(thread: &Thread) -> Self {
        let ended =
            |item: &&Item| matches!(item.kind, ItemKind::ToolCall | ItemKind::Setup) && item.state != ItemState::Open;
        Self { calls: thread.items.iter().filter(ended).count(), turns: ended_turns(thread).len() }
    }

    /// Of the thread, then of each thread at work under it in its folder, a subagent's among them, whose calls change
    /// the same files. T3 Code waits for a subagent to end, which leaves a long one's edits unseen until then. `held`
    /// gives the threads the app holds, and `delegated` those at work under `at`.
    pub fn under(
        at: ThreadAt,
        held: impl Fn(ThreadAt) -> Option<Arc<Thread>>,
        delegated: Vec<ThreadId>,
    ) -> Option<Mutations> {
        let thread = held(at)?;
        let under = delegated.into_iter().filter_map(|child| {
            let child_thread = held(ThreadAt::new(at.machine, child))?;
            (child_thread.folder == thread.folder).then(|| (child, Self::of(&child_thread)))
        });
        Some(iter::once((at.id, Self::of(&thread))).chain(under).collect())
    }
}

/// What a key asks of the pane's app.
#[derive(Debug, PartialEq, Eq)]
pub enum ChangesRequest {
    /// The pane closes.
    Back,
    /// The changes are read again, of the turn now chosen.
    Read,
    /// The comment's field shows, with the keys, to write on the lines marked.
    Write,
    /// The comment's field goes, and what it held with it.
    StopWriting,
    /// The comment goes on the message box of the thread shown, and its field goes.
    Comment(Comment),
    Uncomment(Comment),
}

/// What a key did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pressed {
    /// Whether it was the pane's: one it does not take, while a comment is written, is the comment's to type.
    pub took: bool,
    pub scroll: Option<Scrolled>,
    pub asks: Option<ChangesRequest>,
}

impl Pressed {
    fn took(asks: Option<ChangesRequest>) -> Self {
        Self { took: true, scroll: None, asks }
    }
}

/// What the pane's key needs of where it shows.
pub struct Room {
    /// Whether it has room for two sides.
    pub wide: bool,
    /// How many lines of the change show at once.
    pub page: usize,
    /// The line at the top of the change as it shows.
    pub top: Option<usize>,
}

pub struct ChangesState {
    pub diff: DiffState,
    thread: Option<ThreadAt>,
    /// By the item that opened each, the oldest first.
    turns: Vec<ItemId>,
    turn: Option<ItemId>,
    /// A comment is being written on the lines marked.
    writing: bool,
    /// As the thread and those under it stood when its changes were last asked for.
    read_at: Option<Mutations>,
}

impl Default for ChangesState {
    fn default() -> Self {
        Self {
            diff: DiffState::default().marks_lines(),
            thread: None,
            turns: Vec::new(),
            turn: None,
            writing: false,
            read_at: None,
        }
    }
}

impl ChangesState {
    /// The changes of `thread` are asked for, `quietly` for those since it started read again as they show, the
    /// thread and those under it standing as `now`. Returns the turn chosen, if it is still in the thread, which is
    /// then asked for.
    pub fn reading(
        &mut self,
        thread: ThreadAt,
        turns: Vec<ItemId>,
        now: Option<Mutations>,
        quietly: bool,
    ) -> Option<ItemId> {
        self.read_at = now;
        if quietly {
            self.turns = turns;
            return None;
        }
        let same = self.thread == Some(thread);
        if !same {
            self.turn = None;
        }
        // What it was written on is marked no longer.
        self.writing = false;
        self.diff.read(same);
        self.turn = self.turn.filter(|turn| turns.contains(turn));
        self.turns = turns;
        self.thread = Some(thread);
        self.turn
    }

    pub fn thread(&self) -> Option<ThreadAt> {
        self.thread
    }

    /// Whether what shows is to be read again, quietly, the thread and those under it standing as `now`: they have
    /// moved since it was last read, as T3 Code reads the changes again once something that may have changed the
    /// thread's files has ended. A turn's own changes lie between its checkpoints, and so stay as read; while lines
    /// are marked or a comment is written the change holds still, so that both stay on their lines.
    pub fn stale(&self, now: &Option<Mutations>) -> bool {
        self.turn.is_none() && !self.holds_still() && now.is_some() && *now != self.read_at
    }

    fn holds_still(&self) -> bool {
        self.writing || self.diff.marking()
    }

    /// The answer to the latest read. One read again quietly while lines were marked is let go, and read again once
    /// they are.
    pub fn answered(&mut self, quietly: bool, said: Result<&crate::data::Diff, &str>, clean: impl Fn(&str) -> String) {
        if quietly {
            if self.holds_still() {
                self.read_at = None;
                return;
            }
            self.diff.read(true);
        }
        self.diff.answered(said, clean);
    }

    /// The latest read was not answered, for `why`. What shows stays, and is read again once the link is back.
    pub fn unanswered(&mut self, quietly: bool, why: &str) {
        if quietly {
            self.read_at = None;
        }
        self.diff.unanswered(why);
    }

    pub fn writes(&self) -> bool {
        self.writing
    }

    /// The comment being written, if any, is discarded, as the pane closes or another thread shows.
    pub fn stop_writing(&mut self) {
        self.writing = false;
    }

    /// The pane's keys: `text` is what the comment's field holds.
    pub fn key(&mut self, press: &Press, text: &str, room: &Room) -> Pressed {
        if self.writing {
            return self.write_key(press, text);
        }
        if pressed(press, "escape") && self.diff.marking() {
            self.diff.stop_marking();
            return Pressed::took(None);
        }
        if pressed(press, "escape") {
            return Pressed::took(Some(ChangesRequest::Back));
        }
        match self.diff.mark_key(press, room.page, room.top) {
            Some(Some(MarkRequest::Write)) => {
                self.writing = true;
                return Pressed::took(Some(ChangesRequest::Write));
            }
            Some(Some(MarkRequest::Remove(comment))) => return Pressed::took(Some(ChangesRequest::Uncomment(comment))),
            Some(None) => return Pressed::took(None),
            None => {}
        }
        self.move_key(press, room.wide)
    }

    fn write_key(&mut self, press: &Press, text: &str) -> Pressed {
        if pressed(press, "escape") {
            self.writing = false;
            return Pressed::took(Some(ChangesRequest::StopWriting));
        }
        if !pressed(press, "enter") {
            return Pressed::default();
        }
        let text = text.trim();
        let Some(comment) =
            Some(text).filter(|text| !text.is_empty()).and_then(|text| self.diff.comment(&self.section(), text))
        else {
            return Pressed::took(None);
        };
        self.writing = false;
        self.diff.stop_marking();
        Pressed::took(Some(ChangesRequest::Comment(comment)))
    }

    fn move_key(&mut self, press: &Press, wide: bool) -> Pressed {
        if pressed(press, "r") {
            return Pressed::took(Some(ChangesRequest::Read));
        }
        let (left, right) = (pressed(press, "left"), pressed(press, "right"));
        if left || right {
            let at = self.turn.and_then(|turn| self.turns.iter().position(|opened| *opened == turn));
            let chosen = match (left, at) {
                (true, None) => self.turns.last().copied(),
                (true, Some(at)) => Some(self.turns[at.saturating_sub(1)]),
                (false, Some(at)) => self.turns.get(at + 1).copied(),
                (false, None) => None,
            };
            if chosen == self.turn {
                return Pressed::took(None);
            }
            self.turn = chosen;
            self.diff.forget();
            return Pressed { took: true, scroll: Some(Scrolled::ToFirst), asks: Some(ChangesRequest::Read) };
        }
        match self.diff.key(press, wide) {
            Moved::Not => Pressed::default(),
            Moved::Took => Pressed::took(None),
            Moved::Scroll(scrolled) => Pressed { took: true, scroll: Some(scrolled), asks: None },
        }
    }

    /// The pane's bar: what the changes are of.
    pub fn title(&self) -> String {
        match self.diff.since() {
            None => "Changes".to_owned(),
            Some(Since::Started(commit)) => format!("Changes since the thread started, at {commit}"),
            Some(Since::Now(commit)) => format!("Changes since {commit}"),
            Some(Since::Turn(turn)) => format!("Changes in {}", self.turn_name(*turn)),
            Some(Since::PullRequest) => "The pull request's changes".to_owned(),
        }
    }

    /// What the changes are of, for a comment on them: a turn by its number, which stays as turns are added.
    pub fn section(&self) -> String {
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

    /// Those of the draft's `comments` on the changes shown show under their lines.
    pub fn show_comments(&mut self, comments: &[Comment]) {
        let section = self.section();
        self.diff.show_comments(comments.iter().filter(|comment| comment.section == section).cloned().collect());
    }

    /// The field's title while a comment is written: the lines it is on.
    pub fn writing_on(&self) -> String {
        self.diff.marked_label().unwrap_or_default()
    }

    /// The pane's own keys, the most useful first, as it shows in a pane `wide` or not, `scrolls` where the change
    /// runs past its room and `reachable` where its daemon is. The app adds after them the table's keys it names: while
    /// a comment is written, the key to the next pane; else the keys to the threads, to the terminal where the daemon
    /// is reachable, and to the next pane.
    pub fn hints(&self, wide: bool, scrolls: bool, reachable: bool) -> Vec<Hint> {
        if self.writing {
            return vec![
                Hint::own("enter", "comment"),
                Hint::own("shift+enter", "new line"),
                Hint::own("esc", "cancel"),
            ];
        }
        let own = self.diff.hints(wide, scrolls);
        let keys = [
            Some(Hint::own("esc", if self.diff.marking() { "done" } else { "close" })),
            own.file,
            own.way,
            (!self.turns.is_empty()).then_some(Hint::own("←→", "turn")),
            own.scroll,
        ];
        let read = reachable.then_some(Hint::own("r", "read again"));
        keys.into_iter().flatten().chain(own.marking).chain(read).collect()
    }
}
