//! A thread's terminal, which ctrl+] shows in the thread's place: a bar, and under it the terminal that runs on the
//! daemon's machine, in the thread's folder, drawn as the daemon sends it by an emulator of the interface's own.
//!
//! The daemon runs the terminal, so it goes on while the interface shows the thread, or is closed. Each time the
//! daemon sends the terminal as it stands, the screen draws it on a fresh emulator, which then takes what the
//! terminal's programs write. The emulator is drawn at the terminal's size, which is the room of the client that last
//! typed into it, so that what its programs draw for that size lines up; this interface's room is what it asks for.

use crate::fit::{columns, cut_end, cut_start, one_line};
use nullcode_protocol::{Bytes, ClientMessage, TerminalEvent, TerminalSize, ThreadId, ThreadState};
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::widget::{EmbeddedTerminalOptions, TerminalData};

/// What the terminal shown hands its programs, for the screen to send the daemon: what is typed, or a `reply` to
/// what they asked of the terminal.
pub struct Typed {
    pub thread: ThreadId,
    pub bytes: Vec<u8>,
    pub reply: bool,
}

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
}

/// The terminal of `thread`, as far as the daemon has sent it.
struct Shown {
    thread: ThreadId,
    /// What draws the terminal, once the daemon has sent it.
    emulator: Option<TerminalView>,
    stage: Stage,
    /// The room this interface last asked the daemon to give the terminal.
    room: TerminalSize,
}

#[derive(PartialEq)]
enum Stage {
    /// Asked of the daemon, which has yet to send it.
    Opening,
    Running,
    /// Its shell exited.
    Ended,
    /// No terminal could be started, for this reason, as the daemon said it.
    Failed(String),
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
        Self { view, bar, title, status, area, said, theme, proxy: app.proxy(), shown: None }
    }

    /// The thread whose terminal the page shows, if it shows one.
    pub fn thread(&self) -> Option<ThreadId> {
        self.shown.as_ref().map(|shown| shown.thread)
    }

    /// Takes up the terminal of `thread`, and returns what asks the daemon for it, which starts one if none runs.
    pub fn open(&mut self, app: &App, thread: ThreadId) -> ClientMessage {
        let room = room(app);
        self.shown = Some(Shown { thread, emulator: None, stage: Stage::Opening, room });
        self.area.clear();
        self.area.add(&self.said);
        ClientMessage::OpenTerminal { thread, size: room }
    }

    /// Lets the terminal go, and returns what tells the daemon the interface no longer follows it, which goes on.
    pub fn close(&mut self) -> Option<ClientMessage> {
        self.area.clear();
        let shown = self.shown.take()?;
        Some(ClientMessage::LeaveTerminal { thread: shown.thread })
    }

    /// What asks the daemon for the terminal shown again, on a new connection, which follows nothing.
    pub fn reopen(&mut self, app: &App) -> Option<ClientMessage> {
        let thread = self.thread()?;
        Some(self.open(app, thread))
    }

    /// What asks the daemon to give the terminal shown this interface's room, if it has changed since it was asked.
    pub fn resized(&mut self, app: &App) -> Option<ClientMessage> {
        let shown = self.shown.as_mut().filter(|shown| shown.stage == Stage::Running)?;
        let room = room(app);
        if shown.room == room {
            return None;
        }
        shown.room = room;
        Some(ClientMessage::ResizeTerminal { thread: shown.thread, size: room })
    }

    /// Takes in what the daemon sent of the terminal shown.
    pub fn take(&mut self, app: &App, event: &TerminalEvent) {
        let Some(shown) = &mut self.shown else { return };
        match event {
            TerminalEvent::Screen { size, screen } => {
                let emulator = emulator(app, &self.proxy, shown.thread, *size);
                emulator.write(&screen.0);
                self.area.clear();
                self.area.add(&emulator);
                emulator.focus();
                shown.emulator = Some(emulator);
                shown.stage = Stage::Running;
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
                shown.stage = Stage::Ended;
                // Keys then go to the app, ctrl+c among them, and none to a shell that is gone.
                app.blur();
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
            (_, Some(down)) => down,
            (_, None) if asking => "asking",
            (Stage::Ended, None) => "shell exited",
            (_, None) => crate::list::state_word(state, &self.theme).0,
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
            Stage::Opening => ("Opening the terminal…".to_owned(), self.theme.muted),
            Stage::Failed(reason) => (format!("No terminal: {}", one_line(app, reason)), self.theme.error),
            Stage::Running | Stage::Ended => (String::new(), self.theme.foreground),
        };
        self.said.fg(color).set_text(said);
    }
}

/// An emulator of `size` for the terminal of `thread`, which hands what is typed into it, and its replies, to the
/// screen through `proxy`.
fn emulator(app: &App, proxy: &AppProxy, thread: ThreadId, size: TerminalSize) -> TerminalView {
    let options = EmbeddedTerminalOptions { cols: size.cols, rows: size.rows, ..EmbeddedTerminalOptions::default() };
    let emulator = TerminalView::with_options(app, options).shrink(0.0);
    fit(&emulator, size);
    let proxy = proxy.clone();
    emulator.on_data(move |_, bytes, source| {
        let typed = Typed { thread, bytes: bytes.to_vec(), reply: source == TerminalData::Response };
        // Fails only once the app has ended, when nothing typed has anywhere to go.
        let _ = proxy.send(typed);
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
    use nullcode_protocol::{Bytes, ClientMessage, DaemonMessage, ItemId, TerminalEvent, TerminalSize, ThreadEvent};
    use opentui::testing::TestApp;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// What the daemon sends of the terminal of the thread shown.
    fn terminal(app: &TestApp, event: TerminalEvent) {
        app.proxy().send(DaemonMessage::Terminal { thread: THREAD, event }).unwrap();
    }

    fn output(app: &TestApp, bytes: &[u8]) {
        terminal(app, TerminalEvent::Output { bytes: Bytes::from(bytes) });
    }

    /// The shell's screen as a fresh terminal draws it: a command run, and its prompt.
    const LISTED: &[u8] = b"$ ls\r\nnotes.txt  src\r\n$ ";

    /// A screen `width` by `height` showing the thread, with its terminal shown as the daemon sent it, of
    /// `width` by `height` less the bar, and what it handed the daemon since.
    fn opened(width: u16, height: u16) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = showing(width, height, earlier());
        app.press("ctrl+]");
        let size = TerminalSize { cols: width, rows: height - 1 };
        terminal(&app, TerminalEvent::Screen { size, screen: Bytes::from(LISTED) });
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
        terminal(
            &app,
            TerminalEvent::Screen { size: TerminalSize { cols: 100, rows: 29 }, screen: Bytes::from(LISTED) },
        );
        let shown = settled(&app);

        assert_eq!(
            *sent.borrow(),
            [ClientMessage::OpenTerminal { thread: THREAD, size: TerminalSize { cols: 100, rows: 29 } }]
        );
        assert_eq!(rows(&opening), ["terminal · ~/project idle · ctrl+] thread", "Opening the terminal…"]);
        assert_eq!(rows(&shown), ["terminal · ~/project idle · ctrl+] thread", "$ ls", "notes.txt src", "$"]);
    }

    /// Every key but ctrl+] goes to the terminal's programs, as the emulator encodes it, ctrl+c and esc too, which
    /// on the thread's page quit and interrupt; and what the terminal replies to what its programs ask goes as a
    /// reply.
    #[test]
    fn every_key_but_ctrl_close_bracket_goes_to_the_terminal_and_its_replies_go_as_replies() {
        let (app, sent) = opened(100, 30);

        app.type_text("ls");
        for key in ["enter", "ctrl+c", "esc", "ctrl+t", "tab"] {
            app.press(key);
        }
        output(&app, b"\x1b[6n");
        // The reply is handed on as the output is taken, and reaches the screen after it.
        settled(&app);
        settled(&app);

        let expected: Vec<(Vec<u8>, bool)> = [&b"l"[..], b"s", b"\r", b"\x03", b"\x1b", b"\x14", b"\t"]
            .into_iter()
            .map(|bytes| (bytes.to_vec(), false))
            .chain([(b"\x1b[3;3R".to_vec(), true)])
            .collect();
        assert_eq!(typed(&sent), expected);
        assert!(!app.is_quitting(), "ctrl+c in the terminal quit");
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
            ClientMessage::OpenTerminal { thread: THREAD, size: TerminalSize { cols: 100, rows: 29 } }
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

    /// Once the shell exits the bar says so, keys go to the app again, ctrl+c among them, and ctrl+] twice, to the
    /// thread and back, starts a new shell.
    #[test]
    fn once_the_shell_exits_the_bar_says_so_and_ctrl_c_quits_again() {
        let (app, sent) = opened(100, 30);

        output(&app, b"exit\r\n");
        terminal(&app, TerminalEvent::Ended);
        let ended = settled(&app);
        app.press("ctrl+c");

        assert_eq!(rows(&ended)[0], "terminal · ~/project shell exited · ctrl+] thread", "{ended}");
        assert!(typed(&sent).is_empty());
        assert!(app.is_quitting(), "ctrl+c once the shell exited did not quit");
    }

    /// The interface asks the daemon for its room whenever it changes, and draws the terminal at the size the daemon
    /// gives it, which is the room of whoever typed into it last.
    #[test]
    fn a_resized_interface_asks_for_its_room_and_draws_the_terminal_at_the_size_given() {
        let (app, sent) = opened(100, 30);

        app.resize(60, 20);
        settled(&app);
        terminal(&app, TerminalEvent::Resized { size: TerminalSize { cols: 60, rows: 19 } });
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
        terminal(
            &app,
            TerminalEvent::Screen { size: TerminalSize { cols: 100, rows: 29 }, screen: Bytes::from(LISTED) },
        );
        settled(&app);

        assert_eq!(
            *sent.borrow(),
            [
                ClientMessage::OpenTerminal { thread: THREAD, size: TerminalSize { cols: 100, rows: 29 } },
                ClientMessage::ResizeTerminal { thread: THREAD, size: TerminalSize { cols: 60, rows: 19 } },
            ]
        );
    }

    /// While the link to the daemon is down the bar says so, and once it is back the terminal is asked for again, on
    /// the new connection, which follows nothing.
    #[test]
    fn a_terminal_shown_as_the_link_comes_back_is_asked_for_again() {
        let (app, sent) = opened(100, 30);

        app.proxy().send(dropped()).unwrap();
        let down = settled(&app);
        app.proxy().send(crate::link::Reconnected).unwrap();
        settled(&app);

        assert_eq!(rows(&down)[0], "terminal · ~/project reconnecting · ctrl+] thread", "{down}");
        let open = ClientMessage::OpenTerminal { thread: THREAD, size: TerminalSize { cols: 100, rows: 29 } };
        assert!(sent.borrow().contains(&open), "{:?}", sent.borrow());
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
}
