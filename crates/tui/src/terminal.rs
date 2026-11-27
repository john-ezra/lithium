//! A thread's terminal, which ctrl+] shows in the thread's place: a bar, and under it the terminal that runs on the
//! daemon's machine, in the thread's folder, drawn as the daemon sends it by an emulator of the interface's own.
//!
//! The daemon runs the terminal, so it goes on while the interface shows the thread, or is closed. Each time the
//! daemon sends the terminal as it stands, the page's emulator is reset, as a terminal is, which leaves it as a fresh
//! one, and draws it, and then takes what the terminal's programs write; so whatever has focus keeps it, and the
//! programs hear of no change of focus that was none. The emulator is drawn at the terminal's size, which is the room
//! of the client that last opened it or typed into it, so that what its programs draw for that size lines up; this
//! interface's room is what it asks for.
//!
//! Only the user's keys, pastes, and mouse actions are typing. What the emulator says of itself, its answers to what
//! the programs ask of a terminal and its reports of focus, goes as a reply, which reaches them only from the client
//! whose room the terminal takes. Once the terminal no longer runs, the emulator takes nothing at all, and nothing can
//! give it focus.

use crate::fit::{columns, cut_end, cut_start, one_line};
use nullcode_protocol::{
    Bytes, ClientMessage, TerminalEvent, TerminalId, TerminalSession, TerminalSize, ThreadId, ThreadState,
};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::widget::{EmbeddedTerminalOptions, TerminalData};
use std::cell::Cell;
use std::rc::Rc;

/// What the terminal shown hands its programs, for the screen to send the daemon: what is typed, or a `reply` to
/// what they asked of the terminal.
pub struct Typed {
    pub thread: ThreadId,
    pub bytes: Vec<u8>,
    pub reply: bool,
}

/// The most keys kept while the terminal opens, to hand it once it has: more than anyone types in the moment it takes,
/// and few enough that holding them costs nothing. A paste counts as a key for each of its characters, as typing it
/// would. What does not fit is dropped, and everything after it, so that a key meant to follow it, such as enter, never
/// acts on what came before it alone.
const KEYS_WHILE_OPENING: usize = 256;

/// What a terminal's emulator is written first, to take the daemon's screen of it as a fresh terminal would: a full
/// reset, which leaves no mode, set, line, or line scrolled off from before.
const RESET: &[u8] = b"\x1bc";

/// What a terminal reports a change of focus with, gained and lost, to programs that asked to hear of it.
const FOCUS_REPORTS: [&[u8]; 2] = [b"\x1b[I", b"\x1b[O"];

/// Why a terminal still opening as the link dropped did not open.
const OPENING_DROPPED: &str = "the link to the daemon dropped before it opened";

/// What the bar adds once the terminal has ended, where the daemon gave up on some process in its session: short
/// enough that the bar of a terminal 60 columns wide still names the way back whole.
const OUTLIVED: &str = ", some may run on";

/// What the bar adds once the terminal has ended, where the daemon no longer knows whether everything in its session
/// did, as short.
const UNKNOWN: &str = ", maybe not all";

/// The page that shows a thread's terminal in the thread's place, hidden until it does.
pub struct TerminalPage {
    pub view: View,
    bar: View,
    title: Text,
    status: Text,
    /// Under the bar, where the terminal is drawn, or what is said in its place.
    area: View,
    said: Text,
    theme: Theme,
    proxy: AppProxy,
    shown: Option<Shown>,
    /// The number the next following of a terminal is given, which nothing this interface has asked for yet has.
    next: u64,
}

/// The terminal of `thread`, as far as the daemon has sent it.
struct Shown {
    thread: ThreadId,
    /// The number this interface gave its following of the terminal, which the daemon's every message of it carries.
    following: u64,
    /// The terminal, once the daemon has named it.
    terminal: Option<TerminalId>,
    /// What draws the terminal, once the daemon has sent it.
    emulator: Option<TerminalView>,
    stage: Stage,
    /// The room this interface last asked the daemon to give the terminal.
    room: TerminalSize,
}

enum Stage {
    /// Asked of the daemon, which has yet to send it, with what was typed meanwhile, to hand it once it has.
    Opening(Held),
    Running,
    /// Followed again on a new connection, which has yet to send it; it shows as it was last drawn until then.
    Following,
    /// No longer running, its shell having exited while it showed, or, if `unseen`, while the link was down; with
    /// what the daemon knows of what ran in it.
    Ended {
        unseen: bool,
        session: TerminalSession,
    },
    /// No terminal could be opened, for this reason, in words for the user.
    Failed(String),
}

/// What was typed while the terminal opens, in order, as far as [`KEYS_WHILE_OPENING`] allows.
#[derive(Default)]
struct Held {
    typed: Vec<Typing>,
    /// How many keys what is held counts as; at the most, once something did not fit.
    count: usize,
}

enum Typing {
    Key(KeyEvent),
    Paste(String),
}

impl Held {
    /// Keeps `typing`, which counts as `count` keys, if it fits, and else nothing from now on.
    fn keep(&mut self, typing: Typing, count: usize) {
        match self.count.checked_add(count).filter(|&count| count <= KEYS_WHILE_OPENING) {
            Some(count) => {
                self.typed.push(typing);
                self.count = count;
            }
            None => self.count = KEYS_WHILE_OPENING + 1,
        }
    }
}

/// The room this interface has for a terminal: every row of the app but the bar's.
fn room(app: &App) -> TerminalSize {
    let (cols, rows) = app.size();
    TerminalSize { cols: cols.max(1), rows: rows.saturating_sub(1).max(1) }
}

impl TerminalPage {
    pub fn new(app: &App) -> Self {
        let theme = app.theme();
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let bar =
            View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).height(1).child(&title).child(&status);
        let said = Text::new(app, "").padding_x(1).wrap(WrapMode::Word);
        let area = View::new(app).column().grow(1.0).overflow(Overflow::Hidden).child(&said);
        let view = View::new(app).column().grow(1.0).child(&bar).child(&area).visible(false);
        Self { view, bar, title, status, area, said, theme, proxy: app.proxy(), shown: None, next: 1 }
    }

    /// The thread whose terminal the page shows, if it shows one.
    pub fn thread(&self) -> Option<ThreadId> {
        self.shown.as_ref().map(|shown| shown.thread)
    }

    /// Takes up the terminal of `thread`, as the user asked, and returns what asks the daemon for it, which starts one
    /// if none runs.
    pub fn open(&mut self, app: &App, thread: ThreadId) -> ClientMessage {
        let (room, following) = (room(app), self.following());
        let stage = Stage::Opening(Held::default());
        self.shown = Some(Shown { thread, following, terminal: None, emulator: None, stage, room });
        self.area.clear();
        self.area.add(&self.said);
        ClientMessage::OpenTerminal { thread, size: room, following }
    }

    /// A number for a following of a terminal that no other this interface has asked for has had.
    fn following(&mut self) -> u64 {
        self.next += 1;
        self.next - 1
    }

    /// Lets the terminal go, and returns what tells the daemon the interface no longer follows it, which goes on.
    pub fn close(&mut self) -> Option<ClientMessage> {
        self.area.clear();
        let shown = self.shown.take()?;
        Some(ClientMessage::LeaveTerminal { thread: shown.thread })
    }

    /// What follows the terminal shown again on a new connection, which follows nothing, once the daemon has said
    /// that `thread` is the thread it shows: if the terminal ran as the link dropped. It follows that terminal and no
    /// other, starting none, and the terminal shows as last drawn until the daemon sends it.
    pub fn follow_again(&mut self, app: &App, thread: ThreadId) -> Option<ClientMessage> {
        let following = self.following();
        let shown = self.shown.as_mut().filter(|shown| shown.thread == thread)?;
        let terminal = shown.terminal.filter(|_| matches!(shown.stage, Stage::Running | Stage::Following))?;
        (shown.stage, shown.following, shown.room) = (Stage::Following, following, room(app));
        Some(ClientMessage::FollowTerminal { thread, terminal, size: shown.room, following })
    }

    /// Takes it that the link to the daemon is down: a terminal still opening will not open, and its keys are dropped.
    pub fn disconnected(&mut self) {
        if let Some(shown) = self.shown.as_mut().filter(|shown| matches!(shown.stage, Stage::Opening(_))) {
            shown.stage = Stage::Failed(OPENING_DROPPED.to_owned());
        }
    }

    /// Keeps `key`, pressed while the terminal opens, to hand it once it has, and says whether it was opening.
    pub fn key(&mut self, key: &KeyEvent) -> bool {
        let Some(Shown { stage: Stage::Opening(held), .. }) = &mut self.shown else { return false };
        held.keep(Typing::Key(*key), 1);
        true
    }

    /// Keeps `text`, pasted while the terminal opens, to hand it once it has. A paste once it runs goes to the
    /// emulator, which hands it on.
    pub fn paste(&mut self, text: &str) {
        if let Some(Shown { stage: Stage::Opening(held), .. }) = &mut self.shown {
            held.keep(Typing::Paste(text.to_owned()), text.chars().count());
        }
    }

    /// Whether `typed` is for the terminal shown while it runs, which is the only time anything typed reaches it.
    pub fn takes(&self, typed: &Typed) -> bool {
        let running = |shown: &Shown| matches!(shown.stage, Stage::Running | Stage::Following);
        self.shown.as_ref().is_some_and(|shown| shown.thread == typed.thread && running(shown))
    }

    /// What asks the daemon to give the terminal shown this interface's room, if it has changed since it was asked.
    pub fn resized(&mut self, app: &App) -> Option<ClientMessage> {
        let shown = self.shown.as_mut().filter(|shown| matches!(shown.stage, Stage::Running))?;
        let room = room(app);
        if shown.room == room {
            return None;
        }
        shown.room = room;
        Some(ClientMessage::ResizeTerminal { thread: shown.thread, size: room })
    }

    /// Takes in what the daemon sent of the terminal shown, if it is of this interface's following of it numbered
    /// `following`; what an earlier following sent, still on its way, is passed over.
    pub fn take(&mut self, app: &App, following: u64, event: &TerminalEvent) {
        let Some(shown) = self.shown.as_mut().filter(|shown| shown.following == following) else { return };
        match event {
            TerminalEvent::Screen { terminal, size, screen } => {
                shown.terminal = Some(*terminal);
                let emulator = match &shown.emulator {
                    Some(emulator) => {
                        fit(emulator, *size);
                        emulator.write(RESET);
                        emulator.clone()
                    }
                    None => {
                        let emulator = emulator(app, &self.proxy, shown.thread, *size);
                        self.area.clear();
                        self.area.add(&emulator);
                        shown.emulator = Some(emulator.clone());
                        emulator
                    }
                };
                emulator.write(&screen.0);
                // Focusing what has focus already changes nothing, and tells the programs nothing.
                emulator.focus();
                if let Stage::Opening(held) = std::mem::replace(&mut shown.stage, Stage::Running) {
                    for typing in held.typed {
                        let bytes = match typing {
                            Typing::Key(key) => emulator.encode_key(&key),
                            Typing::Paste(text) => emulator.encode_paste(&text),
                        };
                        let typed = Typed { thread: shown.thread, bytes, reply: false };
                        // Fails only once the app has ended, when nothing typed has anywhere to go.
                        let _ = self.proxy.send(typed);
                    }
                }
            }
            TerminalEvent::Output { bytes } => {
                if let Some(emulator) = &shown.emulator {
                    emulator.write(&bytes.0);
                }
            }
            TerminalEvent::Resized { size } => {
                if let Some(emulator) = &shown.emulator {
                    fit(emulator, *size);
                }
            }
            TerminalEvent::Ended { session } => {
                let unseen = matches!(shown.stage, Stage::Following);
                shown.stage = Stage::Ended { unseen, session: *session };
                // Keys then go to the app, ctrl+c among them, and none to a shell that is gone: neither a key, a
                // click, nor the app can give the emulator focus again.
                if let Some(emulator) = &shown.emulator {
                    emulator.focusable(false);
                }
            }
            TerminalEvent::Failed { reason } => {
                shown.stage = Stage::Failed(reason.clone());
                shown.emulator = None;
                self.area.clear();
                self.area.add(&self.said);
            }
        }
    }

    /// Draws the bar, for the thread in `folder`, as the user knows it, which stands at `state`, or for the link to
    /// the daemon, which is `down` as it says, if it is; and what is said in the terminal's place.
    pub fn draw(&self, app: &App, folder: &str, state: ThreadState, down: Option<&str>) {
        let Some(shown) = &self.shown else { return };
        let asking = state == ThreadState::Asking && down.is_none();
        let word = match (&shown.stage, down) {
            (_, Some(down)) => down.to_owned(),
            (_, None) if asking => "asking".to_owned(),
            (Stage::Ended { unseen, session }, None) => {
                let ended = if *unseen { "ended while disconnected" } else { "shell exited" };
                let known = match session {
                    TerminalSession::Emptied => "",
                    TerminalSession::GivenUp => OUTLIVED,
                    TerminalSession::Unknown => UNKNOWN,
                };
                format!("{ended}{known}")
            }
            (_, None) => crate::list::state_word(state, &self.theme).0.to_owned(),
        };
        let status = format!("{word} · ctrl+] {}", if asking { "answer" } else { "thread" });
        let (background, foreground) = match asking {
            true => (self.theme.warning, self.theme.background),
            false => (self.theme.highlight_bg, self.theme.highlight_fg),
        };
        let width = usize::from(app.size().0);
        // The bar's margins, and a gap before the status.
        let status = cut_end(app, &status, width.saturating_sub(2));
        let room = width.saturating_sub(4 + columns(app, &status));
        let folder = one_line(app, folder);
        // The folder, cut from its start, beside the word that names the page, while a column of it and the ellipsis
        // that marks the cut fit; then the word alone, cut at its end.
        let title = match room.checked_sub(columns(app, "terminal · ")) {
            Some(left @ 2..) => format!("terminal · {}", cut_start(app, &folder, left)),
            _ => cut_end(app, "terminal", room),
        };
        self.bar.bg(background);
        self.title.fg(foreground).set_text(title);
        self.status.fg(foreground).set_text(status);
        let (said, color) = match &shown.stage {
            Stage::Opening(_) => ("Opening the terminal…".to_owned(), self.theme.muted),
            Stage::Failed(reason) => (format!("No terminal: {}", one_line(app, reason)), self.theme.error),
            Stage::Running | Stage::Following | Stage::Ended { .. } => (String::new(), self.theme.foreground),
        };
        self.said.fg(color).set_text(said);
    }
}

/// An emulator of `size` for the terminal of `thread`, which hands what is typed into it, and what it says of itself,
/// to the screen through `proxy`.
fn emulator(app: &App, proxy: &AppProxy, thread: ThreadId, size: TerminalSize) -> TerminalView {
    let options = EmbeddedTerminalOptions { cols: size.cols, rows: size.rows, ..EmbeddedTerminalOptions::default() };
    let emulator = TerminalView::with_options(app, options).shrink(0.0);
    fit(&emulator, size);
    // Whether the emulator was last told it has focus. It hands on its report of a change of focus, as programs ask a
    // terminal for, as input, as it does a key or a paste, once the change is made and before it tells of it; and a
    // click that gives it focus is handed on then too, after the report. So the report is what it hands on while its
    // focus is not what it was last told, and is a report, and all else it hands on as input is typing.
    let told = Rc::new(Cell::new(false));
    emulator.on_focus({
        let told = told.clone();
        move |_, focused| told.set(focused)
    });
    let (proxy, seen) = (proxy.clone(), emulator.downgrade());
    emulator.on_data(move |_, bytes, source| {
        let changing = || seen.upgrade().is_some_and(|emulator| emulator.is_focused() != told.get());
        let reporting_focus = FOCUS_REPORTS.contains(&bytes) && changing();
        let reply = source == TerminalData::Response || reporting_focus;
        // Fails only once the app has ended, when nothing typed has anywhere to go.
        let _ = proxy.send(Typed { thread, bytes: bytes.to_vec(), reply });
    })
}

/// Has `emulator` draw at `size` from now on, from the output that follows, and take up that much of the page.
fn fit(emulator: &TerminalView, size: TerminalSize) {
    if let Some(terminal) = emulator.terminal() {
        // At once, as the output that follows is drawn at it, rather than once the page is next laid out.
        let _ = terminal.resize(size.cols, size.rows);
    }
    emulator.width(size.cols).height(size.rows);
}

impl From<&Typed> for ClientMessage {
    fn from(typed: &Typed) -> Self {
        ClientMessage::TerminalInput { thread: typed.thread, bytes: Bytes(typed.bytes.clone()), reply: typed.reply }
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::*;
    use nullcode_protocol::{
        Bytes, ClientMessage, DaemonMessage, ItemId, TerminalEvent, TerminalId, TerminalSession, TerminalSize,
        ThreadEvent,
    };
    use opentui::testing::TestApp;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// What the daemon sends of the terminal of the thread shown, to the interface's following of it numbered
    /// `following`: 1 for the first it asks for, 2 for the next, and so on.
    fn terminal(app: &TestApp, following: u64, event: TerminalEvent) {
        app.proxy().send(DaemonMessage::Terminal { thread: THREAD, following, event }).unwrap();
    }

    /// What the shell writes, as the first following of its terminal is sent it.
    fn output(app: &TestApp, bytes: &[u8]) {
        terminal(app, 1, TerminalEvent::Output { bytes: Bytes::from(bytes) });
    }

    /// The terminal the daemon names as it sends it.
    const ID: TerminalId = TerminalId(5);

    /// The terminal `ID` as it stands, at `size`, showing `screen`.
    fn screen(size: TerminalSize, screen: &[u8]) -> TerminalEvent {
        TerminalEvent::Screen { terminal: ID, size, screen: Bytes::from(screen) }
    }

    const ENDED: TerminalEvent = TerminalEvent::Ended { session: TerminalSession::Emptied };

    /// The shell's screen as a fresh terminal draws it: a command run, and its prompt.
    const LISTED: &[u8] = b"$ ls\r\nnotes.txt  src\r\n$ ";

    /// A screen `width` by `height` showing the thread, with its terminal shown as the daemon sent it, of
    /// `width` by `height` less the bar, and what it handed the daemon since.
    fn opened(width: u16, height: u16) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = showing(width, height, earlier());
        app.press("ctrl+]");
        let size = TerminalSize { cols: width, rows: height - 1 };
        terminal(&app, 1, screen(size, LISTED));
        settled(&app);
        sent.borrow_mut().clear();
        (app, sent)
    }

    /// What was typed into the terminal, as the daemon was handed it.
    fn typed(sent: &RefCell<Vec<ClientMessage>>) -> Vec<(Vec<u8>, bool)> {
        let sent = sent.borrow();
        let typed = sent.iter().filter_map(|message| match message {
            ClientMessage::TerminalInput { thread, bytes, reply } if *thread == THREAD => {
                Some((bytes.0.clone(), *reply))
            }
            _ => None,
        });
        typed.collect()
    }

    /// Ctrl+] opens the thread's terminal in the thread's place, asking the daemon for it at the room under the bar,
    /// and shows it as the daemon sends it, under a bar that names it and the way back.
    #[test]
    fn ctrl_close_bracket_opens_the_threads_terminal_at_the_room_under_the_bar() {
        let (app, sent) = showing(100, 30, earlier());

        app.press("ctrl+]");
        let opening = settled(&app);
        terminal(&app, 1, screen(TerminalSize { cols: 100, rows: 29 }, LISTED));
        let shown = settled(&app);

        assert_eq!(
            *sent.borrow(),
            [ClientMessage::OpenTerminal { thread: THREAD, size: TerminalSize { cols: 100, rows: 29 }, following: 1 }]
        );
        assert_eq!(rows(&opening), ["terminal · ~/project idle · ctrl+] thread", "Opening the terminal…"]);
        assert_eq!(rows(&shown), ["terminal · ~/project idle · ctrl+] thread", "$ ls", "notes.txt src", "$"]);
    }

    /// Every key but ctrl+] goes to the terminal's programs, as the emulator encodes it, ctrl+c, esc, ctrl+t, ctrl+o,
    /// and ctrl+p too, which on the thread's page quit, interrupt, and show the list, the changes, and what the thread
    /// may run on; and what the terminal replies to what its programs ask goes as a reply.
    #[test]
    fn every_key_but_ctrl_close_bracket_goes_to_the_terminal_and_its_replies_go_as_replies() {
        let (app, sent) = opened(100, 30);

        app.type_text("ls");
        for key in ["enter", "ctrl+c", "esc", "ctrl+t", "ctrl+o", "ctrl+p", "tab"] {
            app.press(key);
        }
        output(&app, b"\x1b[6n");
        // The reply is handed on as the output is taken, and reaches the screen after it.
        settled(&app);
        settled(&app);

        let expected: Vec<(Vec<u8>, bool)> =
            [&b"l"[..], b"s", b"\r", b"\x03", b"\x1b", b"\x14", b"\x0f", b"\x10", b"\t"]
                .into_iter()
                .map(|bytes| (bytes.to_vec(), false))
                .chain([(b"\x1b[3;3R".to_vec(), true)])
                .collect();
        assert_eq!(typed(&sent), expected);
        assert!(!app.is_quitting(), "ctrl+c in the terminal quit");
        let asked = sent.borrow().iter().any(|message| matches!(message, ClientMessage::Choices { .. }));
        assert!(!asked, "ctrl+p in the terminal asked what the thread may run on");
    }

    /// Ctrl+] from what changed in the thread's folder shows the thread's terminal in its place, asking the daemon for
    /// it, and ctrl+] from there gives the thread back. What the daemon says of the changes while the terminal shows,
    /// or of the terminal once it no longer does, draws nothing over the view that shows; and the changes, asked for
    /// again, show what the daemon says then.
    #[test]
    fn the_changes_and_the_terminal_take_each_others_place_and_neither_draws_over_the_other() {
        let (app, sent) = showing(100, 30, earlier());
        let asked = |sent: &RefCell<Vec<ClientMessage>>| {
            let asked = sent.borrow().iter().rev().find_map(|message| match message {
                ClientMessage::Diff { request, .. } => Some(*request),
                _ => None,
            });
            asked.expect("the changes were asked for")
        };
        let size = TerminalSize { cols: 100, rows: 29 };

        app.press("ctrl+o");
        let changes = settled(&app);
        let request = asked(&sent);
        app.press("ctrl+]");
        terminal(&app, 1, screen(size, LISTED));
        let reason = "Git refused".to_owned();
        app.proxy().send(DaemonMessage::NoDiff { thread: THREAD, request, reason: reason.clone() }).unwrap();
        let shown = settled(&app);
        app.press("ctrl+]");
        let back = settled(&app);
        output(&app, b"late");
        let after = settled(&app);
        app.press("ctrl+o");
        let request = asked(&sent);
        app.proxy().send(DaemonMessage::NoDiff { thread: THREAD, request, reason }).unwrap();
        let again = settled(&app);

        assert!(keys(&changes).ends_with("ctrl+c quit · ctrl+] terminal"), "{changes}");
        assert!(sent.borrow().contains(&ClientMessage::OpenTerminal { thread: THREAD, size, following: 1 }));
        assert_eq!(rows(&shown), ["terminal · ~/project idle · ctrl+] thread", "$ ls", "notes.txt src", "$"]);
        assert!(rows(&back)[0].starts_with("Earlier question"), "{back}");
        assert!(sent.borrow().contains(&ClientMessage::LeaveTerminal { thread: THREAD }));
        assert_eq!(after, back);
        assert!(rows(&again)[0].starts_with("Changes"), "{again}");
        assert!(again.contains("Git refused"), "{again}");
    }

    /// Ctrl+] goes back to the thread, which then says its terminal is open, and the terminal goes on in the
    /// daemon; ctrl+] again shows it as the daemon sends it again.
    #[test]
    fn ctrl_close_bracket_goes_back_to_the_thread_which_says_its_terminal_is_open() {
        let (app, sent) = opened(100, 30);
        app.proxy().send(event(ThreadEvent::Terminal { running: true })).unwrap();

        app.press("ctrl+]");
        let back = settled(&app);

        assert_eq!(*sent.borrow(), [ClientMessage::LeaveTerminal { thread: THREAD }]);
        assert_eq!(rows(&back)[0], "Earlier question · ~/project · test idle · terminal open", "{back}");
        assert!(keys(&back).contains("ctrl+] terminal"), "{back}");
        app.press("ctrl+]");
        assert_eq!(
            sent.borrow()[1],
            ClientMessage::OpenTerminal { thread: THREAD, size: TerminalSize { cols: 100, rows: 29 }, following: 2 }
        );
    }

    /// On a narrow terminal the bar still names the terminal, and its folder is cut from its start, so that its end
    /// stays, until there is no room for any of it.
    #[test]
    fn a_narrow_bar_names_the_terminal_and_cuts_its_folder_from_its_start() {
        let bar = |width| rows(&opened(width, 10).0.render().text())[0].clone();

        assert_eq!(bar(40), "terminal · …ject idle · ctrl+] thread");
        assert_eq!(bar(36), "terminal idle · ctrl+] thread");
        assert_eq!(bar(31), "termin… idle · ctrl+] thread");
    }

    /// While the terminal shows, a thread that asks the user turns its bar to the colour of a warning, and says
    /// ctrl+] goes to answer.
    #[test]
    fn the_terminals_bar_says_when_the_thread_asks() {
        let (app, _) = opened(100, 30);

        for message in [
            waiting(2, "Take notes"),
            event(ThreadEvent::TurnStarted { message: ItemId(2) }),
            asks(3, WRITE, None, false),
        ] {
            app.proxy().send(message).unwrap();
        }
        let asking = settled(&app);

        assert_eq!(rows(&asking)[0], "terminal · ~/project asking · ctrl+] answer", "{asking}");
    }

    /// Once the shell exits the bar says so, and keys go to the app again, ctrl+c among them, whatever is pressed or
    /// clicked first; and ctrl+] twice, to the thread and back, starts a new shell.
    #[test]
    fn once_the_shell_exits_the_bar_says_so_and_ctrl_c_quits_again() {
        let (app, sent) = opened(100, 30);

        output(&app, b"exit\r\n");
        terminal(&app, 1, ENDED);
        let ended = settled(&app);
        // Nothing gives the emulator focus again, to take ctrl+c from the app.
        app.press("tab");
        app.press("shift+tab");
        app.click(2, 2);
        settled(&app);
        app.press("ctrl+c");

        assert_eq!(rows(&ended)[0], "terminal · ~/project shell exited · ctrl+] thread", "{ended}");
        assert!(typed(&sent).is_empty());
        assert!(app.is_quitting(), "ctrl+c once the shell exited did not quit");
    }

    /// A terminal that ended with the daemon unable to tell that everything its shell started had ended says so in
    /// its bar, whether it ended while it showed or while the link was down; and so does one the daemon no longer
    /// knows that of, as when another has been opened in its place since, or the daemon has restarted.
    #[test]
    fn a_terminal_that_ended_with_some_of_it_maybe_still_running_says_so() {
        let ended = |session| TerminalEvent::Ended { session };
        let bar = |width, following, session| {
            let (app, _) = opened(width, 20);
            if following > 1 {
                back_with(&app, DaemonMessage::Opened { thread: earlier() });
            }
            terminal(&app, following, ended(session));
            rows(&settled(&app))[0].clone()
        };

        assert_eq!(
            bar(100, 1, TerminalSession::GivenUp),
            "terminal · ~/project shell exited, some may run on · ctrl+] thread"
        );
        let said = "terminal · ~/project ended while disconnected, some may run on · ctrl+] thread";
        assert_eq!(bar(100, 2, TerminalSession::GivenUp), said);
        let said = "terminal · ~/project ended while disconnected, maybe not all · ctrl+] thread";
        assert_eq!(bar(100, 2, TerminalSession::Unknown), said);
        // The longest of the words, 60 columns wide, still name the way back.
        for (session, words) in
            [(TerminalSession::GivenUp, "some may run on"), (TerminalSession::Unknown, "maybe not all")]
        {
            let narrow = bar(60, 2, session);
            assert!(narrow.ends_with(&format!("ended while disconnected, {words} · ctrl+] thread")), "{narrow}");
        }
    }

    /// The interface asks the daemon for its room whenever it changes, and draws the terminal at the size the daemon
    /// gives it, which is the room of whoever typed into it last.
    #[test]
    fn a_resized_interface_asks_for_its_room_and_draws_the_terminal_at_the_size_given() {
        let (app, sent) = opened(100, 30);

        app.resize(60, 20);
        settled(&app);
        terminal(&app, 1, TerminalEvent::Resized { size: TerminalSize { cols: 60, rows: 19 } });
        output(&app, b"\r\n0123456789012345678901234567890123456789012345678901234567890123456789");
        let resized = settled(&app);

        assert_eq!(
            *sent.borrow(),
            [ClientMessage::ResizeTerminal { thread: THREAD, size: TerminalSize { cols: 60, rows: 19 } }]
        );
        assert!(
            rows(&resized).iter().any(|row| row == "012345678901234567890123456789012345678901234567890123456789"),
            "{resized}"
        );
    }

    /// A room that changes while the daemon has yet to send the terminal is asked for once it has, as the terminal
    /// then has the room it was opened at.
    #[test]
    fn a_room_that_changes_while_the_terminal_opens_is_asked_for_once_it_has() {
        let (app, sent) = showing(100, 30, earlier());

        app.press("ctrl+]");
        app.resize(60, 20);
        settled(&app);
        terminal(&app, 1, screen(TerminalSize { cols: 100, rows: 29 }, LISTED));
        settled(&app);

        let (opened, room) = (TerminalSize { cols: 100, rows: 29 }, TerminalSize { cols: 60, rows: 19 });
        assert_eq!(
            *sent.borrow(),
            [
                ClientMessage::OpenTerminal { thread: THREAD, size: opened, following: 1 },
                ClientMessage::ResizeTerminal { thread: THREAD, size: room },
            ]
        );
    }

    /// The link dropped and came back while the terminal showed, with the daemon answering for the thread shown as
    /// `answer`, as the same thread or not.
    fn back_with(app: &TestApp, answer: DaemonMessage) {
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(crate::link::Reconnected).unwrap();
        app.proxy().send(answer).unwrap();
    }

    /// What the interface asked the daemon for, to open a terminal or to follow one again.
    fn opens(sent: &RefCell<Vec<ClientMessage>>) -> Vec<ClientMessage> {
        let sent = sent.borrow();
        let opens = sent.iter().filter(|message| {
            matches!(message, ClientMessage::OpenTerminal { .. } | ClientMessage::FollowTerminal { .. })
        });
        opens.cloned().collect()
    }

    /// While the link to the daemon is down the bar says so, and the terminal shows as it was last drawn. Once the
    /// link is back that terminal is followed again, by the name the daemon gave it, and no other, but only once the
    /// daemon has said that the thread shown is the one it holds.
    #[test]
    fn a_terminal_shown_as_the_link_comes_back_is_followed_again_once_its_thread_is_known_to_be_the_same() {
        let (app, sent) = opened(100, 30);

        app.proxy().send(dropped()).unwrap();
        let down = settled(&app);
        app.proxy().send(crate::link::Reconnected).unwrap();
        settled(&app);
        let before = opens(&sent);
        app.proxy().send(DaemonMessage::Opened { thread: earlier() }).unwrap();
        settled(&app);

        assert_eq!(rows(&down), ["terminal · ~/project reconnecting · ctrl+] thread", "$ ls", "notes.txt src", "$"]);
        assert_eq!(before, []);
        let size = TerminalSize { cols: 100, rows: 29 };
        assert_eq!(opens(&sent), [ClientMessage::FollowTerminal { thread: THREAD, terminal: ID, size, following: 2 }]);
    }

    /// A terminal that ended while the link was down, as one does when its daemon restarts, keeps what it last drew
    /// and says it ended while disconnected; it takes no key but ctrl+], so typing, Tab, and a click do nothing, and
    /// only the user starts a new shell, with ctrl+] to the thread and back.
    #[test]
    fn a_terminal_that_ended_while_the_link_was_down_keeps_what_it_drew_and_only_the_user_starts_another() {
        let (app, sent) = opened(100, 30);

        back_with(&app, DaemonMessage::Opened { thread: earlier() });
        terminal(&app, 2, ENDED);
        let ended = settled(&app);
        app.type_text("ls");
        for key in ["enter", "tab", "shift+tab"] {
            app.press(key);
        }
        app.click(2, 2);
        let after = settled(&app);
        let typed_after = typed(&sent);
        app.press("ctrl+]");
        app.press("ctrl+]");

        let size = TerminalSize { cols: 100, rows: 29 };
        assert_eq!(
            rows(&ended),
            ["terminal · ~/project ended while disconnected · ctrl+] thread", "$ ls", "notes.txt src", "$"]
        );
        assert_eq!(rows(&after), rows(&ended));
        assert_eq!(typed_after, []);
        assert_eq!(
            opens(&sent),
            [
                ClientMessage::FollowTerminal { thread: THREAD, terminal: ID, size, following: 2 },
                ClientMessage::OpenTerminal { thread: THREAD, size, following: 3 },
            ]
        );
    }

    /// A terminal whose shell had exited before the link dropped is not asked for again: nothing of it runs.
    #[test]
    fn a_terminal_whose_shell_had_exited_is_not_followed_again_as_the_link_comes_back() {
        let (app, sent) = opened(100, 30);
        terminal(&app, 1, ENDED);

        back_with(&app, DaemonMessage::Opened { thread: earlier() });
        let back = settled(&app);

        assert_eq!(rows(&back)[0], "terminal · ~/project shell exited · ctrl+] thread", "{back}");
        assert_eq!(opens(&sent), []);
    }

    /// The terminal is about the thread shown, so whatever takes the thread away takes the terminal too: on
    /// reconnecting, a daemon that no longer has the thread, or holds another conversation under its number, has the
    /// explanation show at once in its place, and nothing asks for the terminal of a thread that is not the one shown.
    #[test]
    fn the_terminal_goes_when_its_thread_goes() {
        let other = nullcode_protocol::Thread::new(THREAD, "test", "/srv/other");
        for (answer, why) in [
            (
                DaemonMessage::Refused { reason: "this daemon has no thread 1".to_owned() },
                "this daemon has no thread 1",
            ),
            (DaemonMessage::Opened { thread: other.clone() }, "what it holds as thread 1 is another conversation"),
        ] {
            let (app, sent) = opened(100, 30);

            back_with(&app, answer);
            let gone = settled(&app);

            assert!(!rows(&gone)[0].starts_with("terminal"), "the terminal stayed:\n{gone}");
            let said = format!("The daemon no longer has this thread: {why}");
            assert!(rows(&gone)[1].starts_with(&said), "{gone}");
            assert_eq!(opens(&sent), []);
        }
    }

    /// A thread deleted while its terminal shows, from this interface or another, takes the terminal with it, whether
    /// the daemon says the terminal ended before it says the thread has gone or after: the explanation shows in its
    /// place, and the daemon is told the interface no longer follows the terminal.
    #[test]
    fn the_terminal_goes_when_its_thread_is_deleted() {
        let gone = || DaemonMessage::Gone { thread: THREAD };
        let ended = || DaemonMessage::Terminal { thread: THREAD, following: 1, event: ENDED };
        for told in [[gone(), ended()], [ended(), gone()]] {
            let (app, sent) = opened(100, 30);

            for message in told {
                app.proxy().send(message).unwrap();
            }
            let shown = settled(&app);

            assert!(!rows(&shown)[0].starts_with("terminal"), "the terminal stayed:\n{shown}");
            let said = "The daemon no longer has this thread: this conversation was deleted.";
            assert!(rows(&shown)[1].starts_with(said), "{shown}");
            assert_eq!(*sent.borrow(), [ClientMessage::LeaveTerminal { thread: THREAD }]);
        }
    }

    /// Keys pressed while the terminal opens are kept, and reach it in order once it has, encoded as its programs
    /// asked by then; ctrl+c among them, which then quits nothing.
    #[test]
    fn keys_pressed_while_the_terminal_opens_reach_it_in_order_once_it_has() {
        let (app, sent) = showing(100, 30, earlier());

        app.press("ctrl+]");
        app.type_text("ls");
        for key in ["enter", "ctrl+c", "up"] {
            app.press(key);
        }
        let opening = settled(&app);
        let before = typed(&sent);
        let size = TerminalSize { cols: 100, rows: 29 };
        // The shell's line editor asked for the cursor keys of an application.
        terminal(&app, 1, screen(size, b"\x1b[?1h$ "));
        settled(&app);
        settled(&app);

        assert_eq!(rows(&opening)[1], "Opening the terminal…");
        assert_eq!(before, []);
        assert!(!app.is_quitting(), "ctrl+c while the terminal opened quit");
        let keys: Vec<(Vec<u8>, bool)> =
            [&b"l"[..], b"s", b"\r", b"\x03", b"\x1bOA"].into_iter().map(|bytes| (bytes.to_vec(), false)).collect();
        assert_eq!(typed(&sent), keys);
    }

    /// What the daemon sent of an earlier following of the terminal, still on its way as the terminal is opened
    /// again, is not taken for the answer to the opening, even that the shell ended: the view goes on opening, keeps
    /// the keys pressed meanwhile, and hands them to the terminal the daemon then opens.
    #[test]
    fn what_an_earlier_following_sent_does_not_answer_the_terminal_opened_again() {
        let (app, sent) = opened(100, 30);

        app.press("ctrl+]");
        app.press("ctrl+]");
        app.type_text("ls");
        terminal(&app, 1, ENDED);
        let opening = settled(&app);
        let size = TerminalSize { cols: 100, rows: 29 };
        terminal(&app, 2, screen(size, b"$ "));
        settled(&app);
        settled(&app);

        assert_eq!(rows(&opening)[1], "Opening the terminal…", "{opening}");
        assert_eq!(typed(&sent), [(b"l".to_vec(), false), (b"s".to_vec(), false)]);
    }

    /// Keys pressed while a terminal that does not open opens are dropped, and the view says it could not be opened,
    /// whether the daemon could not start one or the link dropped first.
    #[test]
    fn keys_pressed_while_a_terminal_that_does_not_open_opens_are_dropped_and_the_view_says_why() {
        fn failed(app: &TestApp) {
            let reason = "cannot start a shell in /home/someone/project: gone".to_owned();
            terminal(app, 1, TerminalEvent::Failed { reason });
        }
        fn link_drops(app: &TestApp) {
            back_with(app, DaemonMessage::Opened { thread: earlier() });
        }
        let cases = [
            (failed as fn(&TestApp), "No terminal: cannot start a shell in /home/someone/project: gone"),
            (link_drops, "No terminal: the link to the daemon dropped before it opened"),
        ];
        for (fails, said) in cases {
            let (app, sent) = showing(100, 30, earlier());

            app.press("ctrl+]");
            app.type_text("ls");
            fails(&app);
            let frame = settled(&app);

            assert_eq!(rows(&frame)[1], said, "{frame}");
            assert_eq!(typed(&sent), []);
            assert_eq!(opens(&sent).len(), 1, "{:?}", sent.borrow());
        }
    }

    /// The terminal sent again as it stands, as to a client that fell behind, is drawn without any change of focus,
    /// so its programs hear of none; and the report of focus gained as it opened went as a reply, not as typing.
    #[test]
    fn taking_the_terminal_as_it_stands_changes_no_focus_and_a_focus_report_goes_as_a_reply() {
        let (app, sent) = showing(100, 30, earlier());
        let size = TerminalSize { cols: 100, rows: 29 };
        // A program that asked to hear of focus, as Vim, Neovim, and tmux do.
        let focusing = || screen(size, b"\x1b[?1004h$ ");

        app.press("ctrl+]");
        terminal(&app, 1, focusing());
        settled(&app);
        settled(&app);
        let opening = typed(&sent);
        sent.borrow_mut().clear();
        terminal(&app, 1, focusing());
        settled(&app);
        settled(&app);

        assert_eq!(opening, [(b"\x1b[I".to_vec(), true)]);
        assert_eq!(typed(&sent), []);
    }

    /// A paste goes to the terminal as its programs asked: as it is, or between the marks of a bracketed paste once
    /// they have turned it on.
    #[test]
    fn a_paste_goes_to_the_terminal_bracketed_only_once_its_programs_asked() {
        let (app, sent) = opened(100, 30);

        app.paste("one two");
        output(&app, b"\x1b[?2004h");
        settled(&app);
        app.paste("three");
        settled(&app);

        assert_eq!(typed(&sent), [(b"one two".to_vec(), false), (b"\x1b[200~three\x1b[201~".to_vec(), false)]);
    }

    /// A paste is typing, whatever it holds: one of what the emulator reports a change of focus with goes to the
    /// terminal as typed, as the emulator gives a paste with bracketed paste off, not as a reply.
    #[test]
    fn a_paste_of_what_a_focus_report_is_made_of_is_typing() {
        let (app, sent) = opened(100, 30);

        app.paste("\x1b[I");
        settled(&app);

        let typed = typed(&sent);
        assert!(matches!(&typed[..], [(_, false)]), "{typed:?}");
    }

    /// Pastes made while the terminal opens are kept with the keys, in the order they came, and reach it once it
    /// has, as its programs asked by then, here between the marks of a bracketed paste.
    #[test]
    fn pastes_made_while_the_terminal_opens_reach_it_with_the_keys_in_order() {
        let (app, sent) = showing(100, 30, earlier());

        app.press("ctrl+]");
        app.type_text("a");
        app.paste("one two");
        app.press("enter");
        settled(&app);
        terminal(&app, 1, screen(TerminalSize { cols: 100, rows: 29 }, b"\x1b[?2004h$ "));
        settled(&app);
        settled(&app);

        let pasted = b"\x1b[200~one two\x1b[201~".to_vec();
        assert_eq!(typed(&sent), [(b"a".to_vec(), false), (pasted, false), (b"\r".to_vec(), false)]);
    }

    /// What is kept while the terminal opens is bounded, a paste counting as its characters would typed one by one;
    /// what does not fit is dropped, and so is everything after it, so that a key meant to follow it, such as enter,
    /// never acts on what was kept before it.
    #[test]
    fn what_does_not_fit_while_the_terminal_opens_is_dropped_with_everything_after_it() {
        let (app, sent) = showing(100, 30, earlier());

        app.press("ctrl+]");
        app.paste(&"x".repeat(super::KEYS_WHILE_OPENING - 1));
        app.paste("yz");
        app.press("enter");
        settled(&app);
        terminal(&app, 1, screen(TerminalSize { cols: 100, rows: 29 }, b"$ "));
        settled(&app);
        settled(&app);

        assert_eq!(typed(&sent), [("x".repeat(super::KEYS_WHILE_OPENING - 1).into_bytes(), false)]);
    }

    /// A new thread has no folder on the daemon yet, and so no terminal.
    #[test]
    fn a_new_thread_has_no_terminal() {
        let (app, sent) = starting(100, 30, crate::screen::Start::New { agent: None, folder: PROJECT.to_owned() });

        app.press("ctrl+]");
        let frame = settled(&app);

        assert!(sent.borrow().is_empty());
        assert!(!keys(&frame).contains("terminal"), "{frame}");
    }

    /// A click that gives the view focus, where its program asked to hear of focus and of the mouse, as Vim and tmux
    /// may, goes to the program as typing, though the emulator hands it on after its report of focus gained and before
    /// it says it has focus; only that report goes as a reply.
    #[test]
    fn a_click_that_gives_the_view_focus_is_typing_and_only_the_focus_report_a_reply() {
        let (app, sent) = showing(100, 30, earlier());
        app.press("ctrl+]");
        let size = TerminalSize { cols: 100, rows: 29 };
        terminal(&app, 1, screen(size, b"\x1b[?1000h\x1b[?1006h\x1b[?1004h$ "));
        settled(&app);
        // What the emulator hands on reaches the screen a step after it is handed on.
        app.blur();
        settled(&app);
        settled(&app);
        sent.borrow_mut().clear();

        app.click(2, 2);
        settled(&app);
        settled(&app);

        let (pressed, released) = (b"\x1b[<0;3;2M".to_vec(), b"\x1b[<0;3;2m".to_vec());
        assert_eq!(typed(&sent), [(b"\x1b[I".to_vec(), true), (pressed, false), (released, false)]);
    }
}
