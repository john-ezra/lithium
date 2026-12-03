//! A thread's terminal, which ctrl+] opens beside the thread: a bar, and under it the terminal that runs on the
//! daemon's machine, in the thread's folder, drawn as the daemon sends it by an emulator of the interface's own.
//!
//! The daemon runs the terminal, so it goes on while the interface shows the thread, or is closed, until the user
//! closes it, which the bar asks to be confirmed first, as T3 Code asks before it closes one. Each time the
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

use crate::click::Clicks;
use crate::conversation::ARM_AFTER;
use crate::fit::{columns, cut_end, cut_start, one_line};
use crate::frame::Room;
use crate::keys::key_named;
use crate::keys_line::{self, Line, Named};
use lithium_protocol::{Bytes, ClientMessage, TerminalEvent, TerminalId, TerminalSize, ThreadId, ThreadState};
use opentui::input::KeyEventKind;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::widget::{EmbeddedTerminalOptions, TerminalData};
use std::cell::Cell;
use std::rc::Rc;

/// The keys the bar names, as they are bound now, each where a key is bound to it: the one that gives the thread
/// back, and the one that closes the terminal.
pub struct BarKeys {
    pub back: Option<String>,
    pub close: Option<String>,
}

/// That the terminal shown has taken the keyboard, as a click on it gives it.
pub struct TerminalFocused;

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

/// What the bar asks before the terminal is closed, in place of what it names, and the keys that answer it.
const CLOSE_ASKED: &str = "Close terminal? This stops what runs in it.";
const CLOSE_KEYS: [(&str, &str); 2] = [("ctrl+y close", "ctrl+y"), ("any other key keeps it", "escape")];

/// The page that shows a thread's terminal beside the thread, hidden until it does.
pub struct TerminalPage {
    pub view: View,
    bar: View,
    title: Text,
    status: Text,
    /// The keys the status names, which a click presses.
    named: Named,
    /// Under the bar, where the terminal is drawn, or what is said in its place.
    area: View,
    said: Text,
    /// Where it draws.
    room: Room,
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
    /// Whether the bar asks if the terminal is to be closed, and then whether the key that closes it acts yet: once
    /// the question has shown for [`ARM_AFTER`].
    closing: Option<Rc<Cell<bool>>>,
}

impl Shown {
    /// Whether the terminal runs, as far as the interface knows, or is on its way to.
    fn may_run(&self) -> bool {
        matches!(self.stage, Stage::Opening(_) | Stage::Running | Stage::Following)
    }
}

enum Stage {
    /// Asked of the daemon, which has yet to send it, with what was typed meanwhile, to hand it once it has.
    Opening(Held),
    Running,
    /// Followed again on a new connection, which has yet to send it; it shows as it was last drawn until then.
    Following,
    /// No longer running, its shell having exited while it showed, or, if `unseen`, while the link was down.
    Ended {
        unseen: bool,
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

impl TerminalPage {
    pub fn new(app: &App, room: &Room, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let named = Named::new(clicks);
        named.clicked_in(&status);
        let bar =
            View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).height(1).child(&title).child(&status);
        let said = Text::new(app, "").padding_x(1).wrap(WrapMode::Word);
        let area = View::new(app).column().grow(1.0).overflow(Overflow::Hidden).child(&said);
        let view = View::new(app).column().grow(1.0).child(&bar).child(&area).visible(false);
        Self {
            view,
            bar,
            title,
            status,
            named,
            area,
            said,
            proxy: app.proxy(),
            shown: None,
            next: 1,
            room: room.clone(),
        }
    }

    /// The room the pane has for a terminal: every row of its own but the bar's. None while the pane has no columns, as
    /// while it is hidden, when the terminal keeps the size it had rather than shrink what its programs write to none.
    fn terminal_room(&self) -> Option<TerminalSize> {
        let (cols, rows) = self.room.size();
        (cols > 0).then(|| TerminalSize { cols, rows: rows.saturating_sub(1).max(1) })
    }

    /// The thread whose terminal the page shows, if it shows one.
    pub fn thread(&self) -> Option<ThreadId> {
        self.shown.as_ref().map(|shown| shown.thread)
    }

    /// Takes up the terminal of `thread`, as the user asked, and returns what asks the daemon for it, which starts one
    /// if none runs.
    pub fn open(&mut self, thread: ThreadId) -> ClientMessage {
        // Opened, it shows, so it has room.
        let room = self.terminal_room().unwrap_or(TerminalSize { cols: 1, rows: 1 });
        let (stage, following) = (Stage::Opening(Held::default()), self.following());
        self.shown = Some(Shown { thread, following, terminal: None, emulator: None, stage, room, closing: None });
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
    pub fn leave(&mut self) -> Option<ClientMessage> {
        self.area.clear();
        let shown = self.shown.take()?;
        Some(ClientMessage::LeaveTerminal { thread: shown.thread })
    }

    /// Whether the terminal shown runs, as far as the interface knows, or is on its way to, so that there is one to
    /// close.
    pub fn may_run(&self) -> bool {
        self.shown.as_ref().is_some_and(Shown::may_run)
    }

    /// Has the bar ask whether the terminal shown is to be closed, which [`TerminalPage::answer`] takes the answer to.
    pub fn ask_to_close(&mut self, app: &App) {
        let Some(shown) = self.shown.as_mut().filter(|shown| shown.may_run()) else { return };
        let armed = Rc::new(Cell::new(false));
        let arming = Rc::downgrade(&armed);
        app.set_timeout(ARM_AFTER, move |_| {
            if let Some(armed) = arming.upgrade() {
                armed.set(true);
            }
        });
        shown.closing = Some(armed);
    }

    /// Takes `key` as the answer to whether the terminal is to be closed, if the bar asks, and says whether it is:
    /// ctrl+y closes it, once the question has shown for [`ARM_AFTER`], and before that does nothing, so that one
    /// pressed for the shell as the question came closes nothing; any other key keeps it. `None` where nothing asks,
    /// and the key is the terminal's.
    pub fn answer(&mut self, key: &KeyEvent) -> Option<bool> {
        let shown = self.shown.as_mut()?;
        let armed = shown.closing.as_ref()?.get();
        let closes = key.matches("ctrl+y");
        if key.kind == KeyEventKind::Repeat || (closes && !armed) {
            return Some(false);
        }
        shown.closing = None;
        Some(closes)
    }

    /// What follows the terminal shown again on a new connection, which follows nothing, once the daemon has said
    /// that `thread` is the thread it shows: if the terminal ran as the link dropped. It follows that terminal and no
    /// other, starting none, and the terminal shows as last drawn until the daemon sends it.
    pub fn follow_again(&mut self, thread: ThreadId) -> Option<ClientMessage> {
        let (room, following) = (self.terminal_room(), self.following());
        let shown = self.shown.as_mut().filter(|shown| shown.thread == thread)?;
        let terminal = shown.terminal.filter(|_| matches!(shown.stage, Stage::Running | Stage::Following))?;
        (shown.stage, shown.following, shown.room) = (Stage::Following, following, room.unwrap_or(shown.room));
        Some(ClientMessage::FollowTerminal { thread, terminal, size: shown.room, following })
    }

    /// Takes it that the link to the daemon is down: a terminal still opening will not open, and its keys are dropped,
    /// and none can be closed, so the bar no longer asks.
    pub fn disconnected(&mut self) {
        let Some(shown) = &mut self.shown else { return };
        shown.closing = None;
        if matches!(shown.stage, Stage::Opening(_)) {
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
    pub fn resized(&mut self) -> Option<ClientMessage> {
        let room = self.terminal_room()?;
        let shown = self.shown.as_mut().filter(|shown| matches!(shown.stage, Stage::Running))?;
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
            TerminalEvent::Ended => {
                let unseen = matches!(shown.stage, Stage::Following);
                shown.stage = Stage::Ended { unseen };
                shown.closing = None;
                // Keys then go to the app, ctrl+c among them, and none to a shell that is gone: neither a key, a
                // click, nor the app can give the emulator focus again.
                if let Some(emulator) = &shown.emulator {
                    emulator.focusable(false);
                }
            }
            TerminalEvent::Failed { reason } => {
                shown.stage = Stage::Failed(reason.clone());
                shown.closing = None;
                shown.emulator = None;
                self.area.clear();
                self.area.add(&self.said);
            }
        }
    }

    /// Gives the terminal shown the keyboard, if it has one to take it: one the daemon has sent, that still runs.
    /// Focusing what has focus already changes nothing, and tells the programs nothing.
    pub fn focus(&self) {
        if let Some(emulator) = self.shown.as_ref().and_then(|shown| shown.emulator.as_ref()) {
            emulator.focus();
        }
    }

    /// Whether the terminal shown has the keyboard.
    pub fn has_focus(&self) -> bool {
        let emulator = self.shown.as_ref().and_then(|shown| shown.emulator.as_ref());
        emulator.is_some_and(TerminalView::is_focused)
    }

    /// Gives the terminal shown the colors of the theme now in force as its own defaults, as it took those in force
    /// as it was made, for what runs in it to draw in and ask for.
    pub fn retheme(&self, app: &App) {
        let Some(emulator) = self.shown.as_ref().and_then(|shown| shown.emulator.as_ref()) else { return };
        let theme = app.theme();
        let osc = |number: u8, color: Color| {
            format!("\x1b]{number};rgb:{:02x}/{:02x}/{:02x}\x1b\\", color.r, color.g, color.b)
        };
        emulator.write(osc(10, theme.foreground) + &osc(11, theme.background) + &osc(12, theme.cursor));
    }

    /// Draws the bar, for the thread in `folder`, as the user knows it, which stands at `state`, or for the link to
    /// the daemon, which is `down` as it says, if it is, naming `keys` for the way back to the thread and, while there
    /// is a terminal to close and a daemon to ask, for closing it; or the question whether to close it, while that
    /// asks; and what is said in the terminal's place. The bar is `lit` while its pane has the keys, as the row chosen
    /// is, and is a panel's otherwise.
    pub fn draw(&self, app: &App, folder: &str, state: ThreadState, down: Option<&str>, keys: &BarKeys, lit: bool) {
        let theme = app.theme();
        let Some(shown) = &self.shown else { return };
        let closing = shown.closing.is_some();
        let asking = state == ThreadState::Asking && down.is_none();
        let word = match (&shown.stage, down) {
            (_, Some(down)) => down.to_owned(),
            (_, None) if asking => "asking".to_owned(),
            (Stage::Ended { unseen }, None) => {
                if *unseen { "ended while disconnected" } else { "shell exited" }.to_owned()
            }
            (_, None) => crate::list::state_word(state, &theme).0.to_owned(),
        };
        let close = keys.close.as_ref().filter(|_| shown.may_run() && down.is_none());
        // What the status says, each part with the key it names, if it names one.
        let named = |plain: bool| {
            let back = match (asking, plain) {
                (true, true) => "answer in thread",
                (true, false) => "answer",
                (false, true) => "hide terminal",
                (false, false) => "hide",
            };
            let back = keys.back.as_ref().map(|key| (format!("{key} {back}"), Some(key)));
            let close =
                close.map(|key| (format!("{key} {}", if plain { "close terminal" } else { "close" }), Some(key)));
            [Some((word.clone(), None)), back, close].into_iter().flatten().collect::<Vec<_>>()
        };
        let said = |parts: &[(String, Option<&String>)]| {
            parts.iter().map(|(part, _)| part.as_str()).collect::<Vec<_>>().join(" · ")
        };
        let width = usize::from(self.room.width());
        // The keys in plain words while the word that names the page fits beside them, with the bar's margins and a
        // gap, and else in a word each.
        let plain =
            Some(named(true)).filter(|parts| columns(app, &said(parts)) + columns(app, "terminal") + 4 <= width);
        let asked = CLOSE_KEYS.map(|(part, key)| (part.to_owned(), key.to_owned()));
        let parts = match closing {
            true => asked.iter().map(|(part, key)| (part.clone(), Some(key))).collect(),
            false => plain.unwrap_or_else(|| named(false)),
        };
        let said = said(&parts);
        // Where each key the status names is in it, by bytes.
        let (mut keys, mut at) = (Vec::new(), 0);
        for (part, key) in &parts {
            keys.extend(key.filter(|key| part.starts_with(key.as_str())).map(|key| at..at + key.len()));
            at += part.len() + " · ".len();
        }
        let (background, foreground) = match (asking || closing, lit) {
            (true, _) => (theme.warning, crate::theme::painted(&theme).background),
            (false, true) => (theme.highlight_bg, theme.highlight_fg),
            (false, false) => (theme.surface, theme.muted),
        };
        // The bar's margins, and a gap before the status.
        let status = cut_end(app, &said, width.saturating_sub(2));
        let pressed = parts.iter().map(|(part, key)| (part.as_str(), key.and_then(|key| key_named(key))));
        self.named.show(vec![Line::of(app, 0, pressed, columns(app, &status))]);
        // Its keys are lit as every view's are, but on the warning's fill, where only one color reads.
        let (quiet, lit) = match asking || closing {
            true => (foreground, vec![Span::from(status.clone())]),
            false => (theme.muted, keys_line::lit_in(&status, &said, &keys, foreground)),
        };
        let room = width.saturating_sub(4 + columns(app, &status));
        let folder = one_line(app, folder);
        // The folder, cut from its start, beside the word that names the page, while a column of it and the ellipsis
        // that marks the cut fit; then the word alone, cut at its end.
        let title = match room.checked_sub(columns(app, "terminal · ")) {
            _ if closing => cut_end(app, CLOSE_ASKED, room),
            Some(left @ 2..) => format!("terminal · {}", cut_start(app, &folder, left)),
            _ => cut_end(app, "terminal", room),
        };
        self.bar.bg(background);
        self.title.fg(foreground).set_text(title);
        self.status.fg(quiet).set_text(lit);
        let (said, color) = match &shown.stage {
            Stage::Opening(_) => ("Opening the terminal…".to_owned(), theme.muted),
            Stage::Failed(reason) => (format!("No terminal: {}", one_line(app, reason)), theme.error),
            Stage::Running | Stage::Following | Stage::Ended { .. } => (String::new(), theme.foreground),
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
        let (told, proxy) = (told.clone(), proxy.clone());
        move |_, focused| {
            told.set(focused);
            if focused {
                // Fails only once the app has ended, when nothing has the keys.
                let _ = proxy.send(TerminalFocused);
            }
        }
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
    use lithium_protocol::{Bytes, ClientMessage, DaemonMessage, TerminalEvent, TerminalId, TerminalSize};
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

    const ENDED: TerminalEvent = TerminalEvent::Ended;

    /// The shell's screen as a fresh terminal draws it: a command run, and its prompt.
    const LISTED: &[u8] = b"$ ls\r\nnotes.txt  src\r\n$ ";

    /// The terminal's room on a screen [`COVERED`] by `height`, where it covers the thread: all of the screen but the
    /// thread's bar and session row over it, and its own bar.
    fn room(height: u16) -> TerminalSize {
        TerminalSize { cols: COVERED, rows: height - crate::page::OVER_COMPANION - 1 }
    }

    /// A screen [`COVERED`] by `height` showing the thread, with its terminal shown as the daemon sent it, at its
    /// [`room`], and what it handed the daemon since.
    fn opened(height: u16) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = showing(COVERED, height, earlier());
        app.press("ctrl+]");
        let size = room(height);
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

    /// Every key but ctrl+] goes to the terminal's programs, as the emulator encodes it, ctrl+c, esc, ctrl+t, and
    /// ctrl+o too, which on the thread's page quit, interrupt, and show the list and the changes; and what the
    /// terminal replies to what its programs ask goes as a reply.
    #[test]
    fn every_key_but_ctrl_close_bracket_goes_to_the_terminal_and_its_replies_go_as_replies() {
        let (app, sent) = opened(30);

        app.type_text("ls");
        for key in ["enter", "ctrl+c", "esc", "ctrl+t", "ctrl+o", "tab"] {
            app.press(key);
        }
        output(&app, b"\x1b[6n");
        // The reply is handed on as the output is taken, and reaches the screen after it.
        settled(&app);
        settled(&app);

        let expected: Vec<(Vec<u8>, bool)> = [&b"l"[..], b"s", b"\r", b"\x03", b"\x1b", b"\x14", b"\x0f", b"\t"]
            .into_iter()
            .map(|bytes| (bytes.to_vec(), false))
            .chain([(b"\x1b[3;3R".to_vec(), true)])
            .collect();
        assert_eq!(typed(&sent), expected);
        assert!(!app.is_quitting(), "ctrl+c in the terminal quit");
    }

    /// What is typed goes to the pane that has the keys and nowhere else: with the terminal beside the thread, F6
    /// gives the thread's pane the keys, and nothing typed there reaches the shell, until shift+F6 gives them back.
    #[test]
    fn what_is_typed_goes_only_to_the_pane_that_has_the_keys() {
        let (app, sent) = showing(200, 30, earlier());
        app.press("ctrl+]");
        let asked = sent.borrow().iter().find_map(|message| match message {
            ClientMessage::OpenTerminal { size, .. } => Some(*size),
            _ => None,
        });
        terminal(&app, 1, screen(asked.expect("the terminal was asked for"), LISTED));
        settled(&app);

        app.type_text("ls");
        app.press("f6");
        app.type_text("Half typed");
        let in_thread = settled(&app);
        let typed_before = typed(&sent);
        app.press("shift+f6");
        app.type_text("x");
        settled(&app);

        assert_eq!(typed_before, [(b"l".to_vec(), false), (b"s".to_vec(), false)]);
        assert!(in_thread.contains("Half typed"), "{in_thread}");
        assert_eq!(typed(&sent)[2..], [(b"x".to_vec(), false)]);
    }

    /// A terminal hidden for want of room, as the thread takes the keys where the two cannot show side by side, keeps
    /// the size it had, so that what its programs write meanwhile is not wrapped to no width; shown again, it asks for
    /// the room it then has.
    #[test]
    fn a_terminal_hidden_for_want_of_room_keeps_its_size_until_it_shows_again() {
        let (app, sent) = opened(30);

        app.press("f6");
        settled(&app);
        app.resize(COVERED - 10, 30);
        settled(&app);
        let while_hidden = sent.borrow().clone();
        app.press("f6");
        settled(&app);

        assert_eq!(while_hidden, []);
        let resized =
            sent.borrow().iter().filter(|message| matches!(message, ClientMessage::ResizeTerminal { .. })).count();
        assert_eq!(resized, 1, "{:?}", sent.borrow());
    }

    /// The interface asks the daemon for its room whenever it changes, and draws the terminal at the size the daemon
    /// gives it, which is the room of whoever typed into it last.
    #[test]
    fn a_resized_interface_asks_for_its_room_and_draws_the_terminal_at_the_size_given() {
        let (app, sent) = opened(30);

        app.resize(60, 20);
        settled(&app);
        terminal(&app, 1, TerminalEvent::Resized { size: TerminalSize { cols: 60, rows: 17 } });
        output(&app, b"\r\n0123456789012345678901234567890123456789012345678901234567890123456789");
        let resized = settled(&app);

        assert!(
            matches!(sent.borrow()[..], [ClientMessage::ResizeTerminal { thread: THREAD, .. }]),
            "{:?}",
            sent.borrow()
        );
        assert!(
            rows(&resized).iter().any(|row| row == "012345678901234567890123456789012345678901234567890123456789"),
            "{resized}"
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
        let (app, sent) = opened(30);

        app.proxy().send(dropped()).unwrap();
        let down = settled(&app);
        app.proxy().send(crate::link::Reconnected).unwrap();
        settled(&app);
        let before = opens(&sent);
        app.proxy().send(DaemonMessage::Opened { thread: earlier() }).unwrap();
        settled(&app);

        assert!(down.contains("notes.txt"), "what the terminal drew went with the link:\n{down}");
        assert_eq!(before, []);
        let followed = opens(&sent);
        assert!(
            matches!(followed[..], [ClientMessage::FollowTerminal { thread: THREAD, terminal: ID, following: 2, .. }]),
            "{followed:?}"
        );
    }

    /// A terminal that ended while the link was down, as one does when its daemon restarts, keeps what it last drew
    /// and says it ended while disconnected; it takes no key but ctrl+], so typing, Tab, and a click do nothing, and
    /// only the user starts a new shell, with ctrl+] to the thread and back.
    #[test]
    fn a_terminal_that_ended_while_the_link_was_down_keeps_what_it_drew_and_only_the_user_starts_another() {
        let (app, sent) = opened(30);

        back_with(&app, DaemonMessage::Opened { thread: earlier() });
        terminal(&app, 2, ENDED);
        let ended = settled(&app);
        app.type_text("ls");
        for key in ["enter", "tab", "shift+tab"] {
            app.press(key);
        }
        app.click(2, 2 + crate::page::OVER_COMPANION);
        let after = settled(&app);
        let typed_after = typed(&sent);
        app.press("ctrl+]");
        app.press("ctrl+]");

        assert_eq!(rows(&after), rows(&ended));
        assert_eq!(typed_after, []);
        let asked = opens(&sent);
        assert!(
            matches!(
                asked[..],
                [
                    ClientMessage::FollowTerminal { thread: THREAD, terminal: ID, following: 2, .. },
                    ClientMessage::OpenTerminal { thread: THREAD, following: 3, .. },
                ]
            ),
            "{asked:?}"
        );
    }

    /// The terminal is about the thread shown, so whatever takes the thread away takes the terminal too: on
    /// reconnecting, a daemon that no longer has the thread, or holds another conversation under its number, has the
    /// explanation show at once in its place, and nothing asks for the terminal of a thread that is not the one shown.
    #[test]
    fn the_terminal_goes_when_its_thread_goes() {
        let started_by = Some(lithium_protocol::SendId::new().unwrap());
        let other =
            lithium_protocol::Thread { started_by, ..lithium_protocol::Thread::new(THREAD, "test", "/srv/other") };
        let refused = DaemonMessage::Refused { reason: "this daemon has no thread 1".to_owned() };
        for answer in [refused, DaemonMessage::Opened { thread: other.clone() }] {
            let (app, sent) = opened(30);

            back_with(&app, answer);
            let gone = settled(&app);

            assert!(!gone.contains("notes.txt"), "the terminal stayed:\n{gone}");
            assert!(gone.contains("no longer has this thread"), "{gone}");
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
            let (app, sent) = opened(30);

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
        let (app, sent) = showing(COVERED, 30, earlier());

        app.press("ctrl+]");
        app.type_text("ls");
        for key in ["enter", "ctrl+c", "up"] {
            app.press(key);
        }
        settled(&app);
        let before = typed(&sent);
        let size = room(30);
        // The shell's line editor asked for the cursor keys of an application.
        terminal(&app, 1, screen(size, b"\x1b[?1h$ "));
        settled(&app);
        settled(&app);

        assert_eq!(before, []);
        assert!(!app.is_quitting(), "ctrl+c while the terminal opened quit");
        let keys: Vec<(Vec<u8>, bool)> =
            [&b"l"[..], b"s", b"\r", b"\x03", b"\x1bOA"].into_iter().map(|bytes| (bytes.to_vec(), false)).collect();
        assert_eq!(typed(&sent), keys);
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
        let cases = [(failed as fn(&TestApp), "cannot start a shell"), (link_drops, "dropped before it opened")];
        for (fails, said) in cases {
            let (app, sent) = showing(COVERED, 30, earlier());

            app.press("ctrl+]");
            app.type_text("ls");
            fails(&app);
            let frame = settled(&app);

            assert!(frame.contains(said), "{frame}");
            assert_eq!(typed(&sent), []);
            assert_eq!(opens(&sent).len(), 1, "{:?}", sent.borrow());
        }
    }

    /// The terminal sent again as it stands, as to a client that fell behind, is drawn without any change of focus,
    /// so its programs hear of none; and the report of focus gained as it opened went as a reply, not as typing.
    #[test]
    fn taking_the_terminal_as_it_stands_changes_no_focus_and_a_focus_report_goes_as_a_reply() {
        let (app, sent) = showing(COVERED, 30, earlier());
        let size = room(30);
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
        let (app, sent) = opened(30);

        app.paste("one two");
        output(&app, b"\x1b[?2004h");
        settled(&app);
        app.paste("three");
        settled(&app);

        assert_eq!(typed(&sent), [(b"one two".to_vec(), false), (b"\x1b[200~three\x1b[201~".to_vec(), false)]);
    }

    /// Pastes made while the terminal opens are kept with the keys, in the order they came, and reach it once it
    /// has, as its programs asked by then, here between the marks of a bracketed paste.
    #[test]
    fn pastes_made_while_the_terminal_opens_reach_it_with_the_keys_in_order() {
        let (app, sent) = showing(COVERED, 30, earlier());

        app.press("ctrl+]");
        app.type_text("a");
        app.paste("one two");
        app.press("enter");
        settled(&app);
        terminal(&app, 1, screen(room(30), b"\x1b[?2004h$ "));
        settled(&app);
        settled(&app);

        let pasted = b"\x1b[200~one two\x1b[201~".to_vec();
        assert_eq!(typed(&sent), [(b"a".to_vec(), false), (pasted, false), (b"\r".to_vec(), false)]);
    }

    /// A click that gives the view focus, where its program asked to hear of focus and of the mouse, as Vim and tmux
    /// may, goes to the program as typing, though the emulator hands it on after its report of focus gained and before
    /// it says it has focus; only that report goes as a reply.
    #[test]
    fn a_click_that_gives_the_view_focus_is_typing_and_only_the_focus_report_a_reply() {
        let (app, sent) = showing(COVERED, 30, earlier());
        app.press("ctrl+]");
        let size = room(30);
        terminal(&app, 1, screen(size, b"\x1b[?1000h\x1b[?1006h\x1b[?1004h$ "));
        settled(&app);
        // What the emulator hands on reaches the screen a step after it is handed on.
        app.blur();
        settled(&app);
        settled(&app);
        sent.borrow_mut().clear();

        app.click(2, 2 + crate::page::OVER_COMPANION);
        settled(&app);
        settled(&app);

        let (pressed, released) = (b"\x1b[<0;3;2M".to_vec(), b"\x1b[<0;3;2m".to_vec());
        assert_eq!(typed(&sent), [(b"\x1b[I".to_vec(), true), (pressed, false), (released, false)]);
    }

    /// The key that closes the terminal closes nothing by itself, since closing ends whatever the terminal runs. The
    /// bar asks first, as T3 Code asks before it closes one: ctrl+y pressed before the question has shown for half a
    /// second does nothing, any other key keeps the terminal and reaches no shell, and only ctrl+y once the question
    /// has shown that long asks the daemon to end the terminal.
    #[test]
    fn a_terminal_is_closed_only_once_the_user_confirms_it() {
        rebind(r#"[{"key": "f5", "command": "terminal.close"}]"#);
        let (app, sent) = opened(30);

        app.press("f5");
        app.press("ctrl+y");
        app.advance(crate::conversation::ARM_AFTER);
        app.press("x");
        settled(&app);
        let kept = sent.borrow().clone();
        app.press("f5");
        app.advance(crate::conversation::ARM_AFTER);
        app.press("ctrl+y");
        settled(&app);

        assert_eq!(kept, []);
        assert!(sent.borrow().contains(&ClientMessage::CloseTerminal { thread: THREAD }), "{:?}", sent.borrow());
    }
}
