//! Only the user's keys, pastes, and mouse actions are typing. The emulator's answers to what the programs ask of a
//! terminal, and its focus reports, go as replies, which reach the programs only from the client whose room the
//! terminal takes.

use crate::click::{Click, Clicks};
use crate::companions::{CompanionPane, PaneDrawFacts, PaneSurroundings};
use crate::confirm::Confirm;
use crate::feature::{Answer, Confirmation, Context, Feature, Keyed, Model};
use crate::fit::{columns, cut_end, cut_start, folder_as_shown, one_line};
use crate::frame::Room;
use crate::keys_line::{self, Line, NamedKeys};
use lithium_client::beside;
use lithium_client::commands::terminal::TerminalAt;
use lithium_client::daemons::{Daemons, NotSent, Ticket};
use lithium_client::data::{TerminalEvent, TerminalNumber, TerminalSize, Thread, ThreadId};
use lithium_client::keys::{Command, CommandPlace, Hint, KeyContext, KeyResolution, Reach, Scroll};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::terminal::TerminalResponse;
use lithium_client::terminal_pane::{self, BarKeys, Said, Session, Typing};
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::widget::{EmbeddedTerminalOptions, TerminalData};
use std::cell::Cell;
use std::rc::Rc;

use lithium_client::page_bar;

pub struct TerminalFocused(pub TerminalNumber);

pub struct TerminalInput {
    pub thread: ThreadId,
    pub number: TerminalNumber,
    pub bytes: Vec<u8>,
    pub reply: bool,
}

const FOCUS_REPORTS: [&[u8]; 2] = [b"\x1b[I", b"\x1b[O"];

pub struct TerminalPage {
    pub view: View,
    number: TerminalNumber,
    bar: View,
    title: Text,
    status: Text,
    named: NamedKeys,
    area: View,
    said: Text,
    room: Room,
    proxy: AppProxy,
    shown: Option<TerminalSession>,
    /// The interface's, by which its bar shows the thread's folder.
    home: Option<String>,
}

struct TerminalSession {
    /// Every message the daemon sends of the terminal comes under it, so what an earlier following sent is passed
    /// over. `None` where the daemon could not be asked.
    following: Option<Ticket>,
    emulator: Option<TerminalView>,
    session: Session<KeyEvent>,
}

impl TerminalPage {
    pub fn new(app: &App, number: TerminalNumber, clicks: &Clicks, home: Option<String>) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let named = NamedKeys::new(clicks);
        named.clicked_in(&status);
        let bar =
            View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).height(1).child(&title).child(&status);
        let said = Text::new(app, "").padding_x(1).wrap(WrapMode::Word);
        let area = View::new(app).column().grow(1.0).overflow(Overflow::Hidden).child(&said);
        let view = View::new(app).column().grow(1.0).child(&bar).child(&area).visible(false);
        Self {
            view,
            number,
            bar,
            title,
            status,
            named,
            area,
            said,
            proxy: app.proxy(),
            shown: None,
            room: Room::new(0, 0),
            home,
        }
    }

    fn name(&self) -> String {
        terminal_pane::name(self.number)
    }

    /// None while the pane has no columns, as while it is hidden, so the terminal keeps its size rather than shrink
    /// what its programs write to none.
    fn terminal_room(&self) -> Option<TerminalSize> {
        let (cols, rows) = self.room.size();
        (cols > 0).then(|| TerminalSize { cols, rows: rows.saturating_sub(1).max(1) })
    }

    pub fn thread(&self) -> Option<ThreadId> {
        self.shown.as_ref().map(|shown| shown.session.thread())
    }

    fn following(&self) -> Option<Ticket> {
        self.shown.as_ref().and_then(|shown| shown.following)
    }

    /// Not while the pane has no room, as the shell would take the size it is opened at.
    fn open(&mut self, thread: ThreadId, on: Machine, cx: &mut dyn Context) {
        let Some(room) = self.terminal_room() else { return };
        if let Some(earlier) = self.following() {
            cx.stop_hearing(earlier);
        }
        let at = TerminalAt::new(ThreadAt::new(on, thread), self.number);
        let following = cx.daemons().open_terminal(at, room).ok();
        if let Some(following) = following {
            cx.hear(following);
        }
        let session = Session::asked(thread, room, following.is_some());
        self.shown = Some(TerminalSession { following, emulator: None, session });
        self.area.clear();
        self.area.add(&self.said);
    }

    /// It goes on in the daemon, which sends the interface nothing more of it once it is no longer heard.
    fn leave(&mut self, cx: &mut dyn Context) {
        self.area.clear();
        let Some(shown) = self.shown.take() else { return };
        if let Some(following) = shown.following {
            cx.stop_hearing(following);
        }
    }

    /// The terminal shown, on `on`.
    fn at(&self, on: Machine) -> Option<TerminalAt> {
        let shown = self.shown.as_ref()?;
        Some(TerminalAt::new(ThreadAt::new(on, shown.session.thread()), self.number))
    }

    pub fn may_run(&self) -> bool {
        self.shown.as_ref().is_some_and(|shown| shown.session.may_run())
    }

    /// Call only once the daemon on `on` has said that `thread` is the thread it holds. Follows the terminal it named
    /// before and no other, so it starts none.
    pub fn follow_again(&mut self, thread: ThreadId, on: Machine, cx: &mut dyn Context) {
        let (room, number) = (self.terminal_room(), self.number);
        let Some(shown) = self.shown.as_mut().filter(|shown| shown.session.thread() == thread) else { return };
        let Some((terminal, size)) = shown.session.follow_again(room) else { return };
        if let Some(earlier) = shown.following {
            cx.stop_hearing(earlier);
        }
        let at = TerminalAt::new(ThreadAt::new(on, thread), number);
        shown.following = cx.daemons().follow_terminal(at, terminal, size).ok();
        if let Some(following) = shown.following {
            cx.hear(following);
        }
    }

    fn disconnected(&mut self) {
        if let Some(shown) = &mut self.shown {
            shown.session.dropped();
        }
    }

    /// Returns whether the terminal was opening.
    pub fn key(&mut self, key: &KeyEvent) -> bool {
        self.shown.as_mut().is_some_and(|shown| shown.session.hold(Typing::Key(*key)))
    }

    /// Once the terminal runs, a paste goes to the emulator instead.
    pub fn paste(&mut self, text: &str) {
        if let Some(shown) = &mut self.shown {
            shown.session.hold(Typing::Paste(text.to_owned()));
        }
    }

    pub fn takes(&self, typed: &TerminalInput) -> bool {
        let own = typed.number == self.number;
        own && self.shown.as_ref().is_some_and(|shown| shown.session.thread() == typed.thread && shown.session.runs())
    }

    pub fn resized(&mut self) -> Option<TerminalSize> {
        let room = self.terminal_room()?;
        self.shown.as_mut()?.session.resized(room)
    }

    /// Delivers streamed terminal output directly without redrawing the pane bar.
    /// Returns whether this page owns `ticket` and wants to keep hearing it.
    pub fn take_output(&mut self, ticket: Ticket, bytes: &[u8]) -> bool {
        if self.following() != Some(ticket) {
            return false;
        }
        if let Some(emulator) = self.shown.as_ref().and_then(|shown| shown.emulator.as_ref()) {
            emulator.write(bytes);
        }
        true
    }

    /// Only what its following is answered.
    pub fn take(&mut self, app: &App, said: TerminalResponse) {
        let Some(shown) = self.shown.as_mut() else { return };
        match said {
            TerminalResponse::Event(TerminalEvent::Screen { terminal, size, screen }) => {
                let emulator = match &shown.emulator {
                    Some(emulator) => {
                        fit(emulator, size);
                        emulator.write(terminal_pane::RESET);
                        emulator.clone()
                    }
                    None => {
                        let emulator = emulator(app, &self.proxy, shown.session.thread(), self.number, size);
                        self.area.clear();
                        self.area.add(&emulator);
                        shown.emulator = Some(emulator.clone());
                        emulator
                    }
                };
                emulator.write(&screen.0);
                for typing in shown.session.screen(terminal) {
                    let bytes = match typing {
                        Typing::Key(key) => emulator.encode_key(&key),
                        Typing::Paste(text) => emulator.encode_paste(&text),
                    };
                    let thread = shown.session.thread();
                    let typed = TerminalInput { thread, number: self.number, bytes, reply: false };
                    // Fails only once the app has ended.
                    let _ = self.proxy.send(typed);
                }
            }
            TerminalResponse::Event(TerminalEvent::Output { bytes }) => {
                if let Some(emulator) = &shown.emulator {
                    emulator.write(&bytes.0);
                }
            }
            TerminalResponse::Event(TerminalEvent::Resized { size }) => {
                if let Some(emulator) = &shown.emulator {
                    fit(emulator, size);
                }
            }
            TerminalResponse::Ended => {
                shown.session.ended();
                // So keys go to the app, and none to a shell that is gone.
                if let Some(emulator) = &shown.emulator {
                    emulator.focusable(false);
                }
            }
            TerminalResponse::Failed(reason) => {
                shown.session.failed(reason);
                shown.emulator = None;
                self.area.clear();
                self.area.add(&self.said);
            }
        }
    }

    fn emulator(&self) -> Option<&TerminalView> {
        self.shown.as_ref().and_then(|shown| shown.emulator.as_ref())
    }

    /// The alternate screen, where a program that fills the screen draws, has none.
    pub fn has_history(&self) -> bool {
        let viewport = self.emulator().map(TerminalView::viewport).unwrap_or_default();
        viewport.total > viewport.visible
    }

    pub fn scroll(&self, scroll: Scroll) {
        let Some(emulator) = self.emulator() else { return };
        let viewport = emulator.viewport();
        match terminal_pane::scroll_rows(scroll, viewport.visible, viewport.total) {
            Some(rows) => drop(emulator.scroll_by(rows)),
            None => drop(emulator.scroll_to_bottom()),
        }
    }

    /// Focusing what has focus already tells the programs nothing.
    pub fn focus(&self) {
        if let Some(emulator) = self.emulator() {
            emulator.focus();
        }
    }

    pub fn has_focus(&self) -> bool {
        self.emulator().is_some_and(TerminalView::is_focused)
    }

    pub fn retheme(&self, app: &App) {
        let Some(emulator) = self.emulator() else { return };
        let theme = app.theme();
        let osc = |number: u8, color: Color| {
            format!("\x1b]{number};rgb:{:02x}/{:02x}/{:02x}\x1b\\", color.r, color.g, color.b)
        };
        emulator.write(osc(10, theme.foreground) + &osc(11, theme.background) + &osc(12, theme.cursor));
    }

    pub fn draw(&self, app: &App, folder: &str, thread: &Thread, down: Option<&str>, keys: &BarKeys, lit: bool) {
        let theme = app.theme();
        // `None` while its pane waits for room or for the daemon to open it.
        let session = self.shown.as_ref().map(|shown| &shown.session);
        let asking = beside::asking(thread, down.is_some());
        let word = terminal_pane::bar_word(session, down, asking, thread.terminal_hint(self.number));
        let name = self.name();
        let named = |plain| {
            let parts = terminal_pane::bar_parts(&word, session, down.is_some(), asking, keys, plain);
            parts.into_iter().map(|part| (part.said(), part.key)).collect::<Vec<_>>()
        };
        let said = |parts: &[(String, Option<(String, Command)>)]| {
            parts.iter().map(|(part, _)| part.as_str()).collect::<Vec<_>>().join(" · ")
        };
        let width = usize::from(self.room.width());
        // The 4 is the bar's margins and a gap.
        let plain = Some(named(true)).filter(|parts| columns(app, &said(parts)) + columns(app, &name) + 4 <= width);
        let (background, foreground) = match (asking, lit) {
            (true, _) => (theme.warning, crate::theme::painted(&theme).background),
            (false, true) => (theme.highlight_bg, theme.highlight_fg),
            (false, false) => (theme.surface, theme.muted),
        };
        let parts = plain.unwrap_or_else(|| named(false));
        let said = said(&parts);
        let (mut keys, mut at) = (Vec::new(), 0);
        for (part, key) in &parts {
            keys.extend(key.as_ref().map(|(key, _)| at..at + key.len()));
            at += part.len() + " · ".len();
        }
        // The bar's margins.
        let status = cut_end(app, &said, width.saturating_sub(2));
        let wide = columns(app, &status);
        let pressed =
            parts.iter().map(|(part, key)| (part.as_str(), key.as_ref().map(|(_, command)| Click::Command(*command))));
        self.named.show(vec![Line::of(app, 0, pressed, wide)]);
        // Keys are not lit on the warning's fill, where only one color reads.
        let (quiet, lit) = match asking {
            true => (foreground, vec![Span::from(status.clone())]),
            false => (theme.muted, keys_line::lit_in(&status, &said, &keys, foreground)),
        };
        let room = width.saturating_sub(4 + wide);
        let folder = one_line(app, folder);
        // `2..`: a column of the folder and the ellipsis that marks the cut.
        let title = match room.checked_sub(columns(app, &name) + columns(app, " · ")) {
            Some(left @ 2..) => format!("{name} · {}", cut_start(app, &folder, left)),
            _ => cut_end(app, &name, room),
        };
        self.bar.bg(background);
        self.title.fg(foreground).set_text(title);
        self.status.fg(quiet).set_text(lit);
        let (said, color) = match session.and_then(Session::said) {
            Some(Said { text, fault: true }) => (one_line(app, &text), theme.error),
            Some(Said { text, fault: false }) => (text, theme.muted),
            None => (String::new(), theme.foreground),
        };
        self.said.fg(color).set_text(said);
    }
}

fn emulator(app: &App, proxy: &AppProxy, thread: ThreadId, number: TerminalNumber, size: TerminalSize) -> TerminalView {
    let options = EmbeddedTerminalOptions { cols: size.cols, rows: size.rows, ..EmbeddedTerminalOptions::default() };
    let emulator = TerminalView::with_options(app, options).shrink(0.0);
    fit(&emulator, size);
    // The emulator hands on its focus report as input before `on_focus` fires, and a click that focuses it after the
    // report. So bytes are a focus report only while its focus differs from what `told` last heard; all else is typing.
    let told = Rc::new(Cell::new(false));
    emulator.on_focus({
        let (told, proxy) = (told.clone(), proxy.clone());
        move |_, focused| {
            told.set(focused);
            if focused {
                // Fails only once the app has ended.
                let _ = proxy.send(TerminalFocused(number));
            }
        }
    });
    let (proxy, seen) = (proxy.clone(), emulator.downgrade());
    emulator.on_data(move |_, bytes, source| {
        let changing = || seen.upgrade().is_some_and(|emulator| emulator.is_focused() != told.get());
        let reporting_focus = FOCUS_REPORTS.contains(&bytes) && changing();
        let reply = source == TerminalData::Response || reporting_focus;
        // Fails only once the app has ended.
        let _ = proxy.send(TerminalInput { thread, number, bytes: bytes.to_vec(), reply });
    })
}

fn fit(emulator: &TerminalView, size: TerminalSize) {
    if let Some(terminal) = emulator.terminal() {
        // At once, as the output that follows is drawn at it, rather than at the next layout.
        let _ = terminal.resize(size.cols, size.rows);
    }
    emulator.width(size.cols).height(size.rows);
}

impl TerminalInput {
    pub fn send(&self, daemons: &Daemons, on: Machine) -> Result<(), NotSent> {
        let at = TerminalAt::new(ThreadAt::new(on, self.thread), self.number);
        match self.reply {
            true => daemons.answer_terminal(at, self.bytes.clone()),
            false => daemons.type_into_terminal(at, self.bytes.clone()),
        }
    }
}

impl CompanionPane for TerminalPage {
    fn view(&self) -> &View {
        &self.view
    }

    fn room(&self) -> &Room {
        &self.room
    }

    /// Its keys are its shell's.
    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here", Vec::new())
    }

    fn kind(&self) -> Reach {
        Reach::TERMINAL
    }

    fn running(&self) -> bool {
        self.may_run()
    }

    fn focus(&self, _app: &App) {
        TerminalPage::focus(self);
    }

    /// The terminal's escape is its shell's.
    fn key(&mut self, _app: &App, key: &KeyEvent, _around: &mut PaneSurroundings) -> Keyed {
        Keyed::of(TerminalPage::key(self, key))
    }

    fn paste(&mut self, _app: &App, text: &str, _around: &mut PaneSurroundings) {
        TerminalPage::paste(self, text);
    }

    /// Only while the daemon can be told, so that a terminal it was not told of, or a new room, is asked for once it
    /// can be.
    fn placed(&mut self, around: &mut PaneSurroundings) {
        let model = around.model();
        let Some(shown) = model.shown().filter(|_| model.reachable()) else { return };
        match self.thread() == Some(shown.id) {
            true => {
                if let Some(size) = self.resized() {
                    let _ = around.daemons().resize_terminal(TerminalAt::new(shown, self.number), size);
                }
            }
            false => self.open(shown.id, shown.machine, around),
        }
    }

    fn draw(&mut self, app: &App, model: &Model, drawing: &PaneDrawFacts) {
        let Some(thread) = model.thread_shown() else { return };
        let folder = one_line(app, &folder_as_shown(&thread.folder, self.home.as_deref()));
        // Named as they act in the terminal, whether it has the keys or not.
        let works = |command| drawing.works(command);
        let bindings = drawing.keys.borrow();
        let context = KeyContext {
            terminal_focus: true,
            terminal_open: true,
            turn: thread.running_turn.is_some(),
            ..KeyContext::default()
        };
        let key = |command| {
            bindings.effective(command, |key| {
                bindings.typed(key, CommandPlace::Page, |other| Some(other == command || works(other)), &context)
                    == KeyResolution::Runs(command)
            })
        };
        let keys =
            BarKeys { back: key(Command::Terminal), close: key(Command::ClosePane), several: drawing.terminals > 1 };
        let down = model.down(model.on()).or_else(|| (!model.reachable()).then_some(page_bar::REFRESHING));
        TerminalPage::draw(self, app, &folder, &thread, down, &keys, model.has_keys());
    }

    fn released(&mut self, around: &mut PaneSurroundings) {
        self.leave(around);
    }
}

impl Feature for TerminalPage {
    fn available(&self, _app: &App, command: Command, _model: &Model) -> bool {
        terminal_pane::available(command, self.has_history())
    }

    fn run(&mut self, _app: &App, command: Command, cx: &mut dyn Context) {
        match command {
            Command::ClosePane => {
                let model = cx.model();
                let (on, reachable) = (model.on(), model.reachable());
                // One that has ended closes at once.
                if !self.may_run() {
                    // Its history goes with it, as the question for one that runs says.
                    if let Some(close) = self.at(on).filter(|_| reachable) {
                        let _ = cx.daemons().close_terminal(close);
                    }
                    cx.close();
                } else if reachable {
                    cx.confirm(Confirmation {
                        question: terminal_pane::close_question(self.number),
                        says: terminal_pane::CLOSE_SAYS,
                        choice: Confirm::new(terminal_pane::CLOSE_KEEP, terminal_pane::CLOSE_END),
                    });
                }
            }
            Command::TerminalScroll(scroll) => self.scroll(scroll),
            _ => {}
        }
    }

    /// Its pane closes once the daemon is told, which it cannot be while the link is down.
    fn confirmed(&mut self, _app: &App, cx: &mut dyn Context) {
        let close = self.at(cx.model().on());
        if close.is_some_and(|close| cx.daemons().close_terminal(close).is_ok()) {
            cx.close();
        }
    }

    /// Of its following, every message the daemon sends of the terminal, until the terminal ends or fails.
    fn heard(&mut self, app: &App, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) {
        match answer {
            Answer::Response(Response::Terminal(said)) if self.following() == Some(ticket) => {
                if let TerminalResponse::Event(_) = said {
                    cx.keep_hearing(ticket, machine);
                }
                self.take(app, said);
                // The terminal can take the keys only once the daemon has sent it something.
                if cx.model().has_keys() {
                    TerminalPage::focus(self);
                }
            }
            Answer::Dropped if self.following() == Some(ticket) => self.disconnected(),
            Answer::Dropped | Answer::Response(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::*;
    use lithium_protocol::request;
    use lithium_protocol::{
        Bytes, ClientMessage, DaemonLine, Ended, Failure, TerminalEvent, TerminalId, TerminalNumber, TerminalSize,
        ThreadEvent,
    };
    use opentui::testing::TestApp;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// `nth` counts from 1, one for each terminal the interface asks for.
    fn terminal(app: &TestApp, nth: usize, event: TerminalEvent) {
        app.proxy().send(streamed(following(nth), &event)).unwrap();
    }

    fn ended(nth: usize) -> DaemonLine {
        lithium_testing::end(following(nth), Ended::Completed(()))
    }

    fn output(app: &TestApp, bytes: &[u8]) {
        terminal(app, 1, TerminalEvent::Output { bytes: Bytes::from(bytes) });
    }

    const ID: TerminalId = TerminalId(5);

    fn screen(size: TerminalSize, screen: &[u8]) -> TerminalEvent {
        TerminalEvent::Screen { terminal: ID, size, screen: Bytes::from(screen) }
    }

    const LISTED: &[u8] = b"$ ls\r\nnotes.txt  src\r\n$ ";

    /// Less the thread's bar and session row above it, and the terminal's own bar.
    fn room(height: u16) -> TerminalSize {
        TerminalSize { cols: COVERED, rows: height - crate::page::OVER_COMPANION - 1 }
    }

    fn opened(height: u16) -> (TestApp, Rc<RefCell<Vec<ClientMessage>>>) {
        let (app, sent) = showing(COVERED, height, earlier());
        crate::testing::shortcut(&app, "v t");
        let size = room(height);
        terminal(&app, 1, screen(size, LISTED));
        settled(&app);
        sent.borrow_mut().clear();
        (app, sent)
    }

    fn typed(sent: &RefCell<Vec<ClientMessage>>) -> Vec<(Vec<u8>, bool)> {
        let sent = sent.borrow();
        let typed = sent.iter().filter_map(|message| match message {
            ClientMessage::TerminalInput(request::TerminalInput { thread, bytes, reply, .. }) if *thread == THREAD => {
                Some((bytes.0.clone(), *reply))
            }
            _ => None,
        });
        typed.collect()
    }

    #[test]
    fn every_key_but_the_terminals_own_goes_to_the_terminal_and_its_replies_go_as_replies() {
        // A key the user binds to quitting stays the shell's too.
        rebind(r#"[{"key": "ctrl+c", "command": "app.quit"}]"#);
        let (app, sent) = opened(30);

        app.type_text("ls");
        for key in ["enter", "ctrl+c", "esc", "alt+l", "alt+c", "tab"] {
            app.press(key);
        }
        app.feed(b"\x10\x0e\x0c\x14");
        app.feed(&[crate::testing::LEADER; 2]);
        output(&app, b"\x1b[6n");
        // Twice: the reply is handed on as the output is taken, and reaches the screen a step after.
        settled(&app);
        settled(&app);

        let expected: Vec<(Vec<u8>, bool)> = [
            &b"l"[..],
            b"s",
            b"\r",
            b"\x03",
            b"\x1b",
            b"\x1bl",
            b"\x1bc",
            b"\t",
            b"\x10",
            b"\x0e",
            b"\x0c",
            b"\x14",
            &[crate::testing::LEADER],
        ]
        .into_iter()
        .map(|bytes| (bytes.to_vec(), false))
        .chain([(b"\x1b[3;3R".to_vec(), true)])
        .collect();
        assert_eq!(typed(&sent), expected);
        assert!(!app.is_quitting(), "ctrl+c in the terminal quit");
    }

    #[test]
    fn what_is_typed_goes_only_to_the_pane_that_has_the_keys() {
        let (app, sent) = showing(200, 30, earlier());
        crate::testing::shortcut(&app, "v t");
        let asked = sent.borrow().iter().find_map(|message| match message {
            ClientMessage::OpenTerminal(request::OpenTerminal { size, .. }) => Some(*size),
            _ => None,
        });
        terminal(&app, 1, screen(asked.expect("the terminal was asked for"), LISTED));
        settled(&app);

        app.type_text("ls");
        crate::testing::shortcut(&app, "w j");
        app.type_text("Half typed");
        let in_thread = settled(&app);
        let typed_before = typed(&sent);
        crate::testing::shortcut(&app, "w k");
        app.type_text("x");
        settled(&app);

        assert_eq!(typed_before, [(b"l".to_vec(), false), (b"s".to_vec(), false)]);
        assert!(in_thread.contains("Half typed"), "{in_thread}");
        assert_eq!(typed(&sent)[2..], [(b"x".to_vec(), false)]);
    }

    /// What the shell is asked to take, by opening or resizing.
    fn sizes(sent: &RefCell<Vec<ClientMessage>>) -> Vec<TerminalSize> {
        let sent = sent.borrow();
        let sizes = sent.iter().filter_map(|message| match message {
            ClientMessage::OpenTerminal(request::OpenTerminal { size, .. })
            | ClientMessage::ResizeTerminal(request::ResizeTerminal { size, .. }) => Some(*size),
            _ => None,
        });
        sizes.collect()
    }

    #[test]
    fn a_resized_interface_asks_for_its_room_and_draws_the_terminal_at_the_size_given() {
        let (app, sent) = opened(30);

        app.resize(60, 20);
        settled(&app);
        terminal(&app, 1, TerminalEvent::Resized { size: TerminalSize { cols: 60, rows: 17 } });
        output(&app, b"\r\n0123456789012345678901234567890123456789012345678901234567890123456789");
        let resized = settled(&app);

        assert!(
            matches!(
                sent.borrow()[..],
                [ClientMessage::ResizeTerminal(request::ResizeTerminal { thread: THREAD, .. })]
            ),
            "{:?}",
            sent.borrow()
        );
        assert!(
            rows(&resized).iter().any(|row| row == "012345678901234567890123456789012345678901234567890123456789"),
            "{resized}"
        );
    }

    fn back_with(app: &TestApp, answer: Replying) {
        app.proxy().send(dropped()).unwrap();
        app.proxy().send(lithium_client::link::Reconnected).unwrap();
        app.proxy().send(answer).unwrap();
    }

    fn opens(sent: &RefCell<Vec<ClientMessage>>) -> Vec<ClientMessage> {
        let sent = sent.borrow();
        let opens = sent.iter().filter(|message| {
            matches!(
                message,
                ClientMessage::OpenTerminal(request::OpenTerminal { .. })
                    | ClientMessage::FollowTerminal(request::FollowTerminal { .. })
            )
        });
        opens.cloned().collect()
    }

    #[test]
    fn a_terminal_shown_as_the_link_comes_back_is_followed_again_once_its_thread_is_known_to_be_the_same() {
        let (app, sent) = opened(30);

        app.proxy().send(dropped()).unwrap();
        let down = settled(&app);
        app.proxy().send(lithium_client::link::Reconnected).unwrap();
        settled(&app);
        let before = opens(&sent);
        app.proxy().send(thread_given(earlier())).unwrap();
        settled(&app);

        assert!(down.contains("notes.txt"), "what the terminal drew went with the link:\n{down}");
        assert_eq!(before, []);
        let followed = opens(&sent);
        assert!(
            matches!(
                followed[..],
                [ClientMessage::FollowTerminal(request::FollowTerminal { thread: THREAD, terminal: ID, .. })]
            ),
            "{followed:?}"
        );
    }

    #[test]
    fn a_terminal_that_ended_while_the_link_was_down_keeps_what_it_drew_and_only_the_user_starts_another() {
        let (app, sent) = opened(30);

        back_with(&app, thread_given(earlier()));
        settled(&app);
        app.proxy().send(ended(2)).unwrap();
        let ended = settled(&app);
        app.type_text("ls");
        for key in ["enter", "tab", "shift+tab"] {
            app.press(key);
        }
        app.click(2, 2 + crate::page::OVER_COMPANION);
        let after = settled(&app);
        let typed_after = typed(&sent);
        crate::testing::shortcut(&app, "v t");
        crate::testing::shortcut(&app, "v t");

        assert_eq!(rows(&after), rows(&ended));
        assert_eq!(typed_after, []);
        let asked = opens(&sent);
        assert!(
            matches!(
                asked[..],
                [
                    ClientMessage::FollowTerminal(request::FollowTerminal { thread: THREAD, terminal: ID, .. }),
                    ClientMessage::OpenTerminal(request::OpenTerminal { thread: THREAD, .. }),
                ]
            ),
            "{asked:?}"
        );
    }

    #[test]
    fn the_terminal_goes_when_its_thread_goes() {
        let started_by = Some(lithium_protocol::SendId::new().unwrap());
        let other =
            lithium_protocol::Thread { started_by, ..lithium_protocol::Thread::new(THREAD, "test", "/srv/other") };
        let refused = refusing("this daemon has no thread 1");
        for answer in [refused, thread_given(other.clone())] {
            let (app, sent) = opened(30);

            back_with(&app, answer);
            let gone = settled(&app);

            assert!(!gone.contains("notes.txt"), "the terminal stayed:\n{gone}");
            assert!(gone.contains("no longer has this thread"), "{gone}");
            assert_eq!(opens(&sent), []);
        }
    }

    #[test]
    fn the_terminal_goes_when_its_thread_is_deleted() {
        for gone_first in [true, false] {
            let (app, sent) = opened(30);
            let gone = said_of_thread(ThreadSaid::Gone(THREAD));
            let told = if gone_first { [gone, ended(1)] } else { [ended(1), gone] };

            for message in told {
                app.proxy().send(message).unwrap();
            }
            let shown = settled(&app);

            assert!(!rows(&shown)[0].starts_with("terminal"), "the terminal stayed:\n{shown}");
            let said = "The daemon no longer has this thread: this conversation was deleted.";
            assert!(rows(&shown)[1].starts_with(said), "{shown}");
            // A stream that has ended is not left.
            let left = gone_first.then(|| ClientMessage::LeaveStream(request::LeaveStream { stream: following(1) }));
            assert_eq!(*sent.borrow(), Vec::from_iter(left));
        }
    }

    #[test]
    fn keys_pressed_while_the_terminal_opens_reach_it_in_order_once_it_has() {
        rebind(r#"[{"key": "ctrl+c", "command": "app.quit"}]"#);
        let (app, sent) = showing(COVERED, 30, earlier());

        crate::testing::shortcut(&app, "v t");
        app.type_text("ls");
        for key in ["enter", "ctrl+c", "up"] {
            app.press(key);
        }
        settled(&app);
        let before = typed(&sent);
        let size = room(30);
        // Application cursor keys, as a shell's line editor asks for.
        terminal(&app, 1, screen(size, b"\x1b[?1h$ "));
        settled(&app);
        settled(&app);

        assert_eq!(before, []);
        assert!(!app.is_quitting(), "ctrl+c while the terminal opened quit");
        let keys: Vec<(Vec<u8>, bool)> =
            [&b"l"[..], b"s", b"\r", b"\x03", b"\x1bOA"].into_iter().map(|bytes| (bytes.to_vec(), false)).collect();
        assert_eq!(typed(&sent), keys);
    }

    #[test]
    fn keys_pressed_while_a_terminal_that_does_not_open_opens_are_dropped_and_the_view_says_why() {
        fn failed(app: &TestApp) {
            let reason = "cannot start a shell in /home/someone/project: gone".to_owned();
            app.proxy().send(lithium_testing::end::<()>(following(1), Ended::Failed(Failure::failed(reason)))).unwrap();
        }
        fn link_drops(app: &TestApp) {
            back_with(app, thread_given(earlier()));
        }
        let cases = [(failed as fn(&TestApp), "cannot start a shell"), (link_drops, "dropped before it opened")];
        for (fails, said) in cases {
            let (app, sent) = showing(COVERED, 30, earlier());

            crate::testing::shortcut(&app, "v t");
            app.type_text("ls");
            fails(&app);
            let frame = settled(&app);

            assert!(frame.contains(said), "{frame}");
            assert_eq!(typed(&sent), []);
            assert_eq!(opens(&sent).len(), 1, "{:?}", sent.borrow());
        }
    }

    #[test]
    fn taking_the_terminal_as_it_stands_changes_no_focus_and_a_focus_report_goes_as_a_reply() {
        let (app, sent) = showing(COVERED, 30, earlier());
        let size = room(30);
        // Focus reporting on, as Vim, Neovim, and tmux ask for.
        let focusing = || screen(size, b"\x1b[?1004h$ ");

        crate::testing::shortcut(&app, "v t");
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

    #[test]
    fn pastes_made_while_the_terminal_opens_reach_it_with_the_keys_in_order() {
        let (app, sent) = showing(COVERED, 30, earlier());

        crate::testing::shortcut(&app, "v t");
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

    #[test]
    fn a_click_that_gives_the_view_focus_is_typing_and_only_the_focus_report_a_reply() {
        let (app, sent) = showing(COVERED, 30, earlier());
        crate::testing::shortcut(&app, "v t");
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

    #[test]
    fn a_terminal_is_closed_only_once_the_user_confirms_it() {
        let (app, sent) = opened(30);

        crate::testing::shortcut(&app, "w x");
        app.paste("2\r");
        app.press("enter");
        settled(&app);
        let kept = sent.borrow().clone();
        crate::testing::shortcut(&app, "w x");
        app.press("right");
        app.press("enter");
        settled(&app);

        assert_eq!(kept, []);
        assert!(
            sent.borrow().contains(&ClientMessage::CloseTerminal(request::CloseTerminal {
                thread: THREAD,
                number: TerminalNumber(1)
            })),
            "{:?}",
            sent.borrow()
        );
    }

    #[test]
    fn terminals_hidden_together_are_only_left() {
        let (app, sent) = showing(200, 30, earlier());
        for number in [1, 2] {
            app.proxy()
                .send(event(ThreadEvent::Terminal { number: TerminalNumber(number), running: true, activity: None }))
                .unwrap();
        }
        settled(&app);
        crate::testing::shortcut(&app, "v t");
        settled(&app);
        let shown = sent.borrow().len();
        for (following, size) in [1, 2].into_iter().zip(sizes(&sent)) {
            terminal(&app, following, screen(size, LISTED));
        }
        settled(&app);
        crate::testing::shortcut(&app, "v t");
        settled(&app);

        let leave = |nth| ClientMessage::LeaveStream(request::LeaveStream { stream: following(nth) });
        assert_eq!(sent.borrow()[shown..], [leave(1), leave(2)], "{:?}", sent.borrow());
    }

    #[test]
    fn closing_one_of_several_terminals_gives_the_keys_to_the_terminal_after_it_and_not_the_message_box() {
        let (app, sent) = showing(300, 30, earlier());
        for number in [1, 2, 3] {
            app.proxy()
                .send(event(ThreadEvent::Terminal { number: TerminalNumber(number), running: true, activity: None }))
                .unwrap();
        }
        settled(&app);
        crate::testing::shortcut(&app, "v t");
        settled(&app);
        for (following, size) in [1, 2, 3].into_iter().zip(sizes(&sent)) {
            terminal(&app, following, screen(size, LISTED));
        }
        settled(&app);
        // From terminal 3 back to terminal 1, whose pane is beside the thread's.
        crate::testing::shortcut(&app, "w k");
        crate::testing::shortcut(&app, "w k");
        crate::testing::shortcut(&app, "w x");
        app.press("right");
        app.press("enter");
        settled(&app);
        sent.borrow_mut().clear();
        app.type_text("x");
        let typed = settled(&app);

        let to_two = ClientMessage::TerminalInput(request::TerminalInput {
            thread: THREAD,
            number: TerminalNumber(2),
            bytes: Bytes::from(&b"x"[..]),
            reply: false,
        });
        assert_eq!(sent.borrow()[..], [to_two]);
        assert!(!boxed(&typed).contains('x'), "{typed}");
    }

    #[test]
    fn replacing_a_terminal_only_ends_its_session_after_confirmation() {
        let (app, sent) = opened(30);
        crate::testing::shortcut(&app, "w c");
        app.type_text("changes");
        app.press("enter");
        app.type_text("end terminal");
        app.press("enter");
        app.press("right");
        let closed = || sent.borrow().iter().filter(|msg| matches!(msg, ClientMessage::CloseTerminal(_))).count();
        assert_eq!(closed(), 0);
        app.press("enter");
        settled(&app);
        assert_eq!(closed(), 1);
    }
}
