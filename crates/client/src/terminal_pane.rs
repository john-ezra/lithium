//! A thread's terminal in a pane, apart from drawing it and from the emulator that keeps its screen: how it stands from
//! being asked for to its end, what it holds of what is typed while it opens, when the shell is told of a new room, what
//! closing it does, how a new one is numbered, and every word the pane shows. Each app keeps its emulator beside a
//! [`Session`], feeds the emulator what the daemon sends, and asks the session what follows.

use crate::data::{
    Foreground, ProgramKind, ProgramState, TerminalHint, TerminalId, TerminalNumber, TerminalSize, Thread, ThreadId,
};
use crate::keys::{Command, Scroll};

/// A paste counts a key per character. Once something does not fit, everything after it is dropped too, so a key meant
/// to follow it, such as enter, never acts on what came before it alone.
pub const KEYS_WHILE_OPENING: usize = 256;

/// Fed to the emulator before each screen the daemon sends after the first. The emulator is reset rather than made
/// anew, so focus stays where it was and the programs hear of no change of focus.
pub const RESET: &[u8] = b"\x1bc";

/// Why a terminal asked for did not open, where the link dropped first.
pub const OPENING_DROPPED: &str = "the link to the daemon dropped before it opened";

/// The question asked before a terminal whose shell may run is closed, as the confirmation's words.
pub const CLOSE_SAYS: &str = "This stops what runs in it and clears its history.";
pub const CLOSE_KEEP: &str = "Keep";
pub const CLOSE_END: &str = "End";

/// As T3 Code labels them, though the first is named as it was while a thread had one.
pub fn name(number: TerminalNumber) -> String {
    match number {
        TerminalNumber(1) => "terminal".to_owned(),
        TerminalNumber(number) => format!("terminal {number}"),
    }
}

pub fn close_question(number: TerminalNumber) -> String {
    format!("Close {}?", name(number))
}

/// What the terminal's program, or else its shell, is doing.
pub fn status(hint: TerminalHint) -> String {
    let word = match hint.program {
        Some(ProgramState::Idle) => "program idle",
        Some(ProgramState::Working) => "working",
        Some(ProgramState::Blocked(Some(ProgramKind::Permission))) => "needs permission",
        Some(ProgramState::Blocked(Some(ProgramKind::Question))) => "has a question",
        Some(ProgramState::Blocked(Some(ProgramKind::Auth))) => "needs sign-in",
        Some(ProgramState::Blocked(None)) => "blocked",
        Some(ProgramState::Done) => "result ready",
        Some(ProgramState::Error) => "program failed",
        None => match hint.shell {
            Foreground::Running => "command running",
            Foreground::Exited(Some(code)) => return format!("command exited {code}"),
            Foreground::Exited(None) => "command ended",
            Foreground::Prompt => "at prompt",
            Foreground::Unknown => "activity unknown",
        },
    };
    hint.progress.map_or_else(|| word.to_owned(), |percent| format!("{word} {percent}%"))
}

pub fn label(hint: TerminalHint) -> String {
    format!("terminal {} · {}", hint.number.0, status(hint))
}

/// What the terminal's program last reported: where it came from, its title and its message, as the program gave them,
/// for each app to put on one line of its own. Text a program controls belongs in a labelled detail like this, away
/// from any keys or approval prompts.
pub fn detail(thread: &Thread, hint: TerminalHint) -> Option<String> {
    let activity = thread.reports(hint.number)?;
    let report = activity.primary()?;
    let source = activity.app(report).or_else(|| (!report.id.is_empty()).then_some(report.id.as_str()));
    let text = [source, report.title.as_deref(), report.message.as_deref()].into_iter().flatten().collect::<Vec<_>>();
    Some(text.join(" · ")).filter(|text| !text.is_empty())
}

/// Whether one of the commands the table gives a terminal's pane can run in it. Where there is no history to scroll
/// through, as while a program fills the screen, the key is its own.
pub fn available(command: Command, has_history: bool) -> bool {
    match command {
        Command::TerminalClose => true,
        Command::TerminalScroll(_) => has_history,
        _ => false,
    }
}

/// Rows to scroll the emulator's view by, back through its history where negative, for a scroll command; `None` for
/// the live screen, which the emulator goes back to at once.
pub fn scroll_rows(scroll: Scroll, visible: u32, total: u32) -> Option<i32> {
    let rows = |rows: u32| i32::try_from(rows).unwrap_or(i32::MAX);
    match scroll {
        Scroll::PageUp => Some(-rows(visible)),
        Scroll::PageDown => Some(rows(visible)),
        Scroll::Top => Some(-rows(total)),
        Scroll::Bottom => None,
    }
}

/// Something typed into the terminal, in whatever form the app's keys come in.
#[derive(Clone, Debug, PartialEq)]
pub enum Typing<K> {
    Key(K),
    Paste(String),
}

#[derive(Debug)]
struct Held<K> {
    typed: Vec<Typing<K>>,
    /// Past [`KEYS_WHILE_OPENING`] once something did not fit, so nothing more is kept.
    count: usize,
}

impl<K> Held<K> {
    fn keep(&mut self, typing: Typing<K>) {
        let count = match &typing {
            Typing::Key(_) => 1,
            Typing::Paste(text) => text.chars().count(),
        };
        match self.count.checked_add(count).filter(|&count| count <= KEYS_WHILE_OPENING) {
            Some(count) => {
                self.typed.push(typing);
                self.count = count;
            }
            None => self.count = KEYS_WHILE_OPENING + 1,
        }
    }
}

#[derive(Debug)]
enum Stage<K> {
    Opening(Held<K>),
    Running,
    /// Followed again after the link came back, with its screen yet to come.
    Following,
    /// `unseen` when the shell exited while the link was down.
    Ended {
        unseen: bool,
    },
    Failed(String),
}

/// What closing the pane does, as the session stands and whether its daemon can be reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closing {
    /// One that has ended closes at once, as T3 Code closes it once its shell exits, the daemon told where it can be
    /// so that its history goes with it.
    Now { tell: bool },
    /// One that may run asks first, with [`close_question`], and is closed once the daemon is told.
    Ask,
    /// Nothing can be done while its daemon cannot be told.
    Not,
}

/// What the pane says in its room in place of the terminal, and how.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    pub text: String,
    pub fault: bool,
}

/// One terminal shown in a pane, from asking the daemon for it to its end.
#[derive(Debug)]
pub struct Session<K> {
    thread: ThreadId,
    terminal: Option<TerminalId>,
    stage: Stage<K>,
    /// The size the shell was last asked to take.
    room: TerminalSize,
}

impl<K> Session<K> {
    /// Asked of the daemon at `room`, or, where the daemon could not be asked, failed as the link dropping would have
    /// it.
    pub fn asked(thread: ThreadId, room: TerminalSize, asked: bool) -> Self {
        let stage = match asked {
            true => Stage::Opening(Held { typed: Vec::new(), count: 0 }),
            false => Stage::Failed(OPENING_DROPPED.to_owned()),
        };
        Self { thread, terminal: None, stage, room }
    }

    pub fn thread(&self) -> ThreadId {
        self.thread
    }

    /// The terminal the daemon named, once it has sent its screen.
    pub fn terminal(&self) -> Option<TerminalId> {
        self.terminal
    }

    /// Whether its shell may be running, so that closing it asks first and its keys are the shell's.
    pub fn may_run(&self) -> bool {
        matches!(self.stage, Stage::Opening(_) | Stage::Running | Stage::Following)
    }

    /// Whether what is typed goes to the shell now.
    pub fn runs(&self) -> bool {
        matches!(self.stage, Stage::Running | Stage::Following)
    }

    pub fn opening(&self) -> bool {
        matches!(self.stage, Stage::Opening(_))
    }

    /// Kept, while it opens, to reach it once it has. Says whether it was opening.
    pub fn hold(&mut self, typing: Typing<K>) -> bool {
        let Stage::Opening(held) = &mut self.stage else { return false };
        held.keep(typing);
        true
    }

    /// Its screen came, with the terminal the daemon named: it runs, and what was typed while it opened goes to it now,
    /// in order.
    pub fn screen(&mut self, terminal: TerminalId) -> Vec<Typing<K>> {
        self.terminal = Some(terminal);
        match std::mem::replace(&mut self.stage, Stage::Running) {
            Stage::Opening(held) => held.typed,
            _ => Vec::new(),
        }
    }

    pub fn ended(&mut self) {
        let unseen = matches!(self.stage, Stage::Following);
        self.stage = Stage::Ended { unseen };
    }

    pub fn failed(&mut self, reason: String) {
        self.stage = Stage::Failed(reason);
    }

    /// The link dropped: one still opening never will.
    pub fn dropped(&mut self) {
        if self.opening() {
            self.stage = Stage::Failed(OPENING_DROPPED.to_owned());
        }
    }

    /// The size to tell the shell, where its room changed while it runs.
    pub fn resized(&mut self, room: TerminalSize) -> Option<TerminalSize> {
        if !matches!(self.stage, Stage::Running) || self.room == room {
            return None;
        }
        self.room = room;
        Some(room)
    }

    /// Call only once the daemon has said that the thread is the one it holds, as the link comes back: the terminal it
    /// named before to follow at `room`, or at its last size where the pane has none now. It starts no other.
    pub fn follow_again(&mut self, room: Option<TerminalSize>) -> Option<(TerminalId, TerminalSize)> {
        let terminal = self.terminal.filter(|_| self.runs())?;
        let size = room.unwrap_or(self.room);
        (self.stage, self.room) = (Stage::Following, size);
        Some((terminal, size))
    }

    pub fn closing(&self, reachable: bool) -> Closing {
        match (self.may_run(), reachable) {
            (false, tell) => Closing::Now { tell },
            (true, true) => Closing::Ask,
            (true, false) => Closing::Not,
        }
    }

    /// What shows in the pane's room in place of the terminal: while it opens, and why it did not.
    pub fn said(&self) -> Option<Said> {
        match &self.stage {
            Stage::Opening(_) => Some(Said { text: "Opening the terminal…".to_owned(), fault: false }),
            Stage::Failed(reason) => Some(Said { text: format!("No terminal: {reason}"), fault: true }),
            Stage::Running | Stage::Following | Stage::Ended { .. } => None,
        }
    }

    /// Whether the emulator's screen shows, kept after the shell ended so that what it drew stays.
    pub fn shows_screen(&self) -> bool {
        !matches!(self.stage, Stage::Opening(_) | Stage::Failed(_))
    }
}

/// The keys a terminal's bar names, by the bindings in force.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BarKeys {
    pub back: Option<String>,
    pub close: Option<String>,
    /// Whether other terminals show beside it, which its back key hides with it.
    pub several: bool,
}

/// What the terminal's bar says at its right: how it stands, then its keys. `down` is the word for its machine's link
/// where that is down, and `asking` whether its thread asks the user something, which its back key answers.
pub fn bar_word<K>(session: Option<&Session<K>>, down: Option<&str>, asking: bool, hint: TerminalHint) -> String {
    match (session.map(|session| &session.stage), down) {
        (_, Some(down)) => down.to_owned(),
        (_, None) if asking => "asking".to_owned(),
        (Some(Stage::Ended { unseen }), None) => {
            if *unseen { "ended while disconnected" } else { "shell exited" }.to_owned()
        }
        (_, None) => status(hint),
    }
}

/// One part of the bar's right: what is said, or a key with what it does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BarPart {
    pub key: Option<(String, Command)>,
    pub words: String,
}

impl BarPart {
    /// As the bar says it, the key first.
    pub fn said(&self) -> String {
        match &self.key {
            Some((key, _)) => format!("{key} {}", self.words),
            None => self.words.clone(),
        }
    }
}

/// The parts of the bar's right: in full where they fit, and else `plain` false, in short. The close key is named
/// only while the shell may run and its daemon can be told.
pub fn bar_parts<K>(
    word: &str,
    session: Option<&Session<K>>,
    down: bool,
    asking: bool,
    keys: &BarKeys,
    plain: bool,
) -> Vec<BarPart> {
    let back = match (asking, plain, keys.several) {
        (true, true, _) => "answer in thread",
        (true, false, _) => "answer",
        (false, true, false) => "hide terminal",
        (false, true, true) => "hide terminals",
        (false, false, _) => "hide",
    };
    let keyed =
        |key: &String, command, words: &str| BarPart { key: Some((key.clone(), command)), words: words.to_owned() };
    let back = keys.back.as_ref().map(|key| keyed(key, Command::Terminal, back));
    let runs = session.is_some_and(Session::may_run) && !down;
    let close = keys.close.as_ref().filter(|_| runs);
    let close = close.map(|key| keyed(key, Command::TerminalClose, if plain { "close terminal" } else { "close" }));
    [Some(BarPart { key: None, words: word.to_owned() }), back, close].into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_typed_while_opening_past_the_bound_is_dropped_with_all_after_it() {
        let mut session = Session::asked(ThreadId(1), TerminalSize { cols: 80, rows: 24 }, true);
        session.hold(Typing::Paste("x".repeat(KEYS_WHILE_OPENING - 1)));
        session.hold(Typing::Paste("too long".to_owned()));
        session.hold(Typing::Key('\r'));

        let typed = session.screen(TerminalId(1));

        assert_eq!(typed, [Typing::Paste("x".repeat(KEYS_WHILE_OPENING - 1))]);
    }
}
