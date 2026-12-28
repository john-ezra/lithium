//! A thread's terminal in a pane, as the terminal interface shows it: the shell the daemon runs for the thread on its
//! machine, with every key but the few that leave it, pastes, its history, and its bar saying how it stands and what
//! its keys do. How it stands from opening to its end, and every word, are the client library's
//! ([`lithium_client::terminal_pane`]); the screen is kept by the emulator ([`emulator`]); this draws the screen and
//! carries what the user does to the shell.
//!
//! Only the user's keys, pastes and pointer are typing. The emulator's answers to what the programs ask of a terminal,
//! and its focus reports, go as replies, which reach the programs only from the client whose room the terminal takes.

mod emulator;
mod screen;

use crate::daemons::{Daemons, Link};
use crate::feature::{Ask, BarPart, Confirmation, Heard, KeyState, PaneBar, View};
use crate::keys::{self, Command, KeyContext};
use crate::look::{CODE, Look, MARGIN, UNIT};
use crate::parts;
use crate::shown::{PaneOf, Showing};
use emulator::{Emulator, Pointer, PointerAction, PointerButton};
use gpui::{
    App, ClipboardItem, Context, EventEmitter, FocusHandle, InteractiveElement, IntoElement, Keystroke, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render, ScrollEvent, Size,
    Styled, Subscription, Window, div, px,
};
use lithium_client::beside;
use lithium_client::client::{Notice, Outcome, Part, Ticket};
use lithium_client::commands::terminal::TerminalAt;
use lithium_client::data::{TerminalEvent, TerminalHint, TerminalNumber, TerminalSize};
use lithium_client::keys::{PaneKeys, Reach};
use lithium_client::local::{folder_as_shown, home};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::palette::Rgb;
use lithium_client::response::Response;
use lithium_client::response::terminal::TerminalResponse;
use lithium_client::terminal_pane::{self, BarKeys, Closing, Session, Typing};
use std::cell::RefCell;
use std::rc::Rc;

/// Rows one step of the wheel scrolls the history, as the terminal interface's emulator scrolls it.
const WHEEL_ROWS: i32 = 3;

/// The subset of thread state that `Terminal::bar` actually displays, used to ignore unrelated thread updates.
#[derive(Clone, PartialEq, Eq)]
struct BarSeen {
    asking: bool,
    hint: TerminalHint,
    folder: String,
}

pub struct Terminal {
    number: TerminalNumber,
    /// The page's thread as the pane opened, whose terminal it is.
    at: Option<ThreadAt>,
    focus: FocusHandle,
    /// Every message the daemon sends of the terminal comes under it, so what an earlier following sent is passed
    /// over.
    following: Option<Ticket>,
    session: Option<Session<Keystroke>>,
    emulator: Option<Emulator>,
    /// Row-level shaped text cache persisted across renders of this terminal's canvas.
    cache: Rc<RefCell<screen::ScreenCache>>,
    /// The colors the emulator was given, so that it is given them again as the look changes.
    colors: [Rgb; 3],
    /// Where the screen lies, and the size of a cell, as last laid out.
    laid: Laid,
    /// What the programs last heard of the pane's focus.
    told_focus: bool,
    /// The cell a press of the pointer began in, from which a drag selects.
    anchor: Option<(u16, u16)>,
    /// Wheel travel not yet a whole row.
    wheel: f32,
    home: Option<String>,
    bar_seen: Option<BarSeen>,
    _focus: [Subscription; 2],
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Laid {
    origin: Point<Pixels>,
    cell: Size<Pixels>,
    /// The cells the pane holds, none while it has no room.
    room: Option<TerminalSize>,
}

impl EventEmitter<Ask> for Terminal {}

impl Terminal {
    pub fn new(number: TerminalNumber, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let focused = cx.on_focus_in(&focus, window, |terminal: &mut Self, _, cx| terminal.focus_moved(true, cx));
        let left = cx.on_focus_out(&focus, window, |terminal: &mut Self, _, _, cx| terminal.focus_moved(false, cx));
        let at = Showing::global(cx).page().thread();
        let bar_seen = bar_seen(at, number, cx);
        Self {
            number,
            at,
            focus,
            following: None,
            session: None,
            emulator: None,
            cache: Rc::new(RefCell::new(screen::ScreenCache::default())),
            colors: colors_of(cx),
            laid: Laid::default(),
            told_focus: false,
            anchor: None,
            wheel: 0.,
            home: home().map(|home| home.to_string_lossy().into_owned()),
            bar_seen,
            _focus: [focused, left],
        }
    }

    fn terminal_at(&self) -> Option<TerminalAt> {
        Some(TerminalAt::new(self.at?, self.number))
    }

    /// Whether the thread's daemon can be told anything.
    fn reachable(&self, cx: &App) -> bool {
        self.at.is_some_and(|at| down(at.machine, cx).is_none())
    }

    /// The pane was laid out with this much room: the terminal is asked for at it, where the daemon can be asked, and
    /// the shell told of a room that changed.
    fn laid_out(&mut self, laid: Laid, cx: &mut Context<Self>) {
        let moved = self.laid.room != laid.room;
        self.laid = laid;
        let Some(room) = laid.room else { return };
        match &mut self.session {
            None => self.open(room, cx),
            Some(session) if moved => {
                if let Some(size) = session.resized(room)
                    && let (Some(at), Some(client)) = (self.terminal_at(), Daemons::global(cx).client())
                {
                    client.resize_terminal(at, size);
                }
            }
            Some(_) => {}
        }
    }

    /// Not before the pane has room, as the shell takes the size it is opened at.
    fn open(&mut self, room: TerminalSize, cx: &mut Context<Self>) {
        let Some(at) = self.at.filter(|_| self.reachable(cx)) else { return };
        let terminal = TerminalAt::new(at, self.number);
        self.following = Daemons::global(cx).client().map(|client| client.open_terminal(terminal, room));
        self.session = Some(Session::asked(at.id, room, self.following.is_some()));
        cx.notify();
    }

    /// The daemon held the thread again as the link came back: the terminal it named before is followed again.
    fn follow_again(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.terminal_at() else { return };
        let Some(session) = &mut self.session else { return };
        let Some((terminal, size)) = session.follow_again(self.laid.room) else { return };
        let Some(client) = Daemons::global(cx).client() else { return };
        if let Some(earlier) = self.following {
            client.stop_hearing(earlier);
        }
        self.following = Some(client.follow_terminal(at, terminal, size));
    }

    fn send(&self, bytes: Vec<u8>, reply: bool, cx: &App) {
        let (Some(at), Some(client)) = (self.terminal_at(), Daemons::global(cx).client()) else { return };
        if bytes.is_empty() {
            return;
        }
        match reply {
            true => client.answer_terminal(at, bytes),
            false => client.type_into_terminal(at, bytes),
        };
    }

    /// What the user typed, which brings the view back to the live screen, as terminals do.
    fn type_in(&self, bytes: Vec<u8>, cx: &App) {
        if let Some(emulator) = &self.emulator
            && !bytes.is_empty()
        {
            emulator.scroll(None);
        }
        self.send(bytes, false, cx);
    }

    fn answered(&mut self, outcome: &Outcome, window: &mut Window, cx: &mut Context<Self>) {
        match outcome {
            Outcome::Response(Response::Terminal(said)) => self.take(said.clone(), window, cx),
            Outcome::Dropped => {
                self.following = None;
                if let Some(session) = &mut self.session {
                    session.dropped();
                }
            }
            _ => return,
        }
        cx.notify();
    }

    fn take(&mut self, said: TerminalResponse, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else { return };
        match said {
            TerminalResponse::Event(TerminalEvent::Screen { terminal, size, screen }) => {
                let first = self.emulator.is_none();
                match &mut self.emulator {
                    Some(emulator) => {
                        emulator.resize(size);
                        emulator.write(terminal_pane::RESET);
                    }
                    None => match Emulator::new(size, self.colors) {
                        Ok(made) => self.emulator = Some(made),
                        Err(reason) => return session.failed(reason),
                    },
                }
                let Some(emulator) = &self.emulator else { return };
                emulator.write(&screen.0);
                let mut typed = Vec::new();
                for typing in session.screen(terminal) {
                    typed.extend(match typing {
                        Typing::Key(key) => emulator.key(&key),
                        Typing::Paste(text) => emulator.paste(&text),
                    });
                }
                let replies = emulator.replies();
                // Taking the terminal as it stands, as the link comes back, tells the programs of no change of focus.
                let focused = first && self.focus.is_focused(window);
                let report = if focused { emulator.focus(true) } else { Vec::new() };
                self.told_focus |= focused;
                self.send(replies, true, cx);
                self.send(report, true, cx);
                self.send(typed, false, cx);
            }
            TerminalResponse::Event(TerminalEvent::Output { bytes }) => {
                if let Some(emulator) = &self.emulator {
                    emulator.write(&bytes.0);
                    let replies = emulator.replies();
                    self.send(replies, true, cx);
                }
            }
            TerminalResponse::Event(TerminalEvent::Resized { size }) => {
                if let Some(emulator) = &mut self.emulator {
                    emulator.resize(size);
                }
            }
            TerminalResponse::Ended => session.ended(),
            TerminalResponse::Failed(reason) => {
                session.failed(reason);
                self.emulator = None;
            }
        }
    }

    fn focus_moved(&mut self, focused: bool, cx: &mut Context<Self>) {
        if self.told_focus != focused
            && let (Some(emulator), Some(session)) = (&self.emulator, &self.session)
            && session.runs()
        {
            self.told_focus = focused;
            self.send(emulator.focus(focused), true, cx);
        }
        cx.notify();
    }

    fn paste(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(session) = &mut self.session else { return };
        if session.hold(Typing::Paste(text.clone())) || !session.runs() {
            return;
        }
        if let Some(emulator) = &self.emulator {
            self.type_in(emulator.paste(&text), cx);
        }
    }

    /// The cell at a point of the window, kept within the screen.
    fn cell_at(&self, position: Point<Pixels>) -> (u16, u16, f32, f32) {
        let Laid { origin, cell, room } = self.laid;
        let room = room.unwrap_or(TerminalSize { cols: 1, rows: 1 });
        let col = ((position.x - origin.x) / cell.width).max(0.);
        let row = ((position.y - origin.y) / cell.height).max(0.);
        let clamp = |at: f32, most: u16| (at.floor() as u16).min(most.saturating_sub(1));
        (clamp(col, room.cols), clamp(row, room.rows), col, row)
    }

    /// The pointer goes to the programs where they follow them, which says whether it went.
    fn pointed(
        &self,
        action: PointerAction,
        position: Point<Pixels>,
        held: bool,
        modifiers: Modifiers,
        cx: &App,
    ) -> bool {
        let runs = self.session.as_ref().is_some_and(Session::runs);
        let Some(emulator) = self.emulator.as_ref().filter(|emulator| runs && emulator.tracks_pointer()) else {
            return false;
        };
        let (_, _, col, row) = self.cell_at(position);
        let (shift, alt, control) = (modifiers.shift, modifiers.alt, modifiers.control);
        let bytes = emulator.pointer(Pointer { action, col, row, shift, alt, control, held });
        let sent = !bytes.is_empty();
        self.send(bytes, false, cx);
        sent
    }

    fn pressed(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let button = match event.button {
            MouseButton::Left => PointerButton::Left,
            MouseButton::Middle => PointerButton::Middle,
            MouseButton::Right => PointerButton::Right,
            _ => return,
        };
        if self.pointed(PointerAction::Press(button), event.position, true, event.modifiers, cx) {
            return;
        }
        if button == PointerButton::Left
            && let Some(emulator) = &self.emulator
        {
            emulator.clear_selection();
            let (col, row, ..) = self.cell_at(event.position);
            self.anchor = Some((col, row));
            cx.notify();
        }
    }

    fn moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let held = event.pressed_button == Some(MouseButton::Left);
        if self.pointed(PointerAction::Move, event.position, held, event.modifiers, cx) {
            return;
        }
        if let (Some(anchor), Some(emulator), true) = (self.anchor, &self.emulator, held) {
            let (col, row, ..) = self.cell_at(event.position);
            emulator.select(anchor, (col, row));
            cx.notify();
        }
    }

    /// A selection made is copied as it ends, as the terminal interface copies one.
    fn released(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        let button = match event.button {
            MouseButton::Left => PointerButton::Left,
            MouseButton::Middle => PointerButton::Middle,
            MouseButton::Right => PointerButton::Right,
            _ => return,
        };
        if self.pointed(PointerAction::Release(button), event.position, false, event.modifiers, cx) {
            return;
        }
        if self.anchor.take().is_some()
            && let Some(emulator) = &self.emulator
        {
            let selected = emulator.selected_text();
            if !selected.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(selected));
            }
        }
    }

    /// A step the programs do not take scrolls the history.
    fn wheeled(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let rows = event.delta.pixel_delta(self.laid.cell.height).y / self.laid.cell.height.max(px(1.));
        self.wheel += rows;
        let steps = self.wheel.trunc();
        self.wheel -= steps;
        if steps == 0. {
            return;
        }
        let action = if steps > 0. { PointerAction::WheelUp } else { PointerAction::WheelDown };
        let mut sent = false;
        for _ in 0..(steps.abs() as usize) {
            sent |= self.pointed(action, event.position, false, event.modifiers, cx);
        }
        if !sent && let Some(emulator) = &self.emulator {
            emulator.scroll(Some(-(steps as i32) * WHEEL_ROWS));
            cx.notify();
        }
    }

    fn has_history(&self) -> bool {
        let viewport = self.emulator.as_ref().map(Emulator::viewport).unwrap_or_default();
        viewport.total > viewport.visible
    }
}

/// The word for the machine's link where it is down, or the thread not yet held again, as the terminal interface says
/// it: none while the daemon can be told.
fn down(machine: Machine, cx: &App) -> Option<&'static str> {
    let daemons = Daemons::global(cx);
    let state = daemons.snapshot().machines().into_iter().find(|state| state.machine == machine);
    match state.as_ref().and_then(|state| state.down.as_ref().map(|down| (down, state.updating))) {
        Some((down, updating)) => {
            Some(lithium_client::down::word(machine, down.outage, updating, crate::reopen::reopens(cx)).0)
        }
        None if daemons.link() != Link::Linked || state.is_none() => Some("refreshing"),
        None => None,
    }
}

fn bar_seen(at: Option<ThreadAt>, number: TerminalNumber, cx: &App) -> Option<BarSeen> {
    let at = at?;
    let snapshot = Daemons::global(cx).snapshot();
    let thread = snapshot.thread(at)?.thread();
    let asking = beside::asking(&thread, down(at.machine, cx).is_some());
    Some(BarSeen { asking, hint: thread.terminal_hint(number), folder: thread.folder.clone() })
}

/// Foreground, background and cursor, as the terminal interface gives its emulator its theme.
fn colors_of(cx: &App) -> [Rgb; 3] {
    let palette = &Look::global(cx).palette;
    [palette.foreground, palette.background, palette.foreground]
}

impl View for Terminal {
    fn available(&self, command: Command, _cx: &App) -> bool {
        terminal_pane::available(command, self.has_history())
    }

    fn run(&mut self, command: Command, _window: &mut Window, cx: &mut Context<Self>) {
        match command {
            Command::ClosePane => {
                let closing = match &self.session {
                    Some(session) => session.closing(self.reachable(cx)),
                    None => Closing::Now { tell: false },
                };
                match closing {
                    Closing::Now { tell } => {
                        if tell && let (Some(at), Some(client)) = (self.terminal_at(), Daemons::global(cx).client()) {
                            client.close_terminal(at);
                        }
                        cx.emit(Ask::Close);
                    }
                    Closing::Ask => cx.emit(Ask::Confirm(Confirmation::new(
                        terminal_pane::close_question(self.number),
                        terminal_pane::CLOSE_SAYS,
                        [terminal_pane::CLOSE_KEEP, terminal_pane::CLOSE_END],
                    ))),
                    Closing::Not => {}
                }
            }
            Command::TerminalScroll(scroll) => {
                if let Some(emulator) = &self.emulator {
                    let viewport = emulator.viewport();
                    emulator.scroll(terminal_pane::scroll_rows(scroll, viewport.visible, viewport.total));
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    /// Every key that reaches it is its shell's, but the paste key of a terminal on this desktop.
    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let held = &keystroke.modifiers;
        if keystroke.key == "v" && ((held.control && held.shift) || held.platform) {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                self.paste(text, cx);
            }
            return true;
        }
        let Some(session) = &mut self.session else { return false };
        if session.hold(Typing::Key(keystroke.clone())) {
            return true;
        }
        if !session.runs() {
            return false;
        }
        if let Some(emulator) = &self.emulator {
            emulator.clear_selection();
            self.type_in(emulator.key(keystroke), cx);
            cx.notify();
        }
        true
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        let running = self.session.as_ref().is_some_and(Session::may_run);
        let pane = PaneKeys { kind: Reach::TERMINAL, over: None, holds_keys: false, running };
        KeyState { pane: Some(pane), ..KeyState::default() }
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn context(&self, context: &mut KeyContext, keyed: bool, _cx: &App) {
        context.terminal_open = true;
        context.terminal_focus |= keyed;
    }

    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) if self.following == Some(*ticket) => {
                self.answered(outcome, window, cx);
            }
            Heard::Notice(Notice::Reopened(at)) if self.at == Some(*at) => {
                self.follow_again(cx);
                self.bar_seen = bar_seen(self.at, self.number, cx);
                cx.notify();
            }
            Heard::Notice(Notice::Thread(at)) if self.at == Some(*at) => {
                let seen = bar_seen(self.at, self.number, cx);
                if seen != self.bar_seen {
                    self.bar_seen = seen;
                    cx.notify();
                }
            }
            Heard::Notice(Notice::Changed(Part::Machines)) | Heard::Link | Heard::Shown => {
                self.bar_seen = bar_seen(self.at, self.number, cx);
                cx.notify();
            }
            Heard::Confirmed(_) => {
                if let (Some(at), Some(client)) = (self.terminal_at(), Daemons::global(cx).client())
                    && self.reachable(cx)
                {
                    client.close_terminal(at);
                    cx.emit(Ask::Close);
                }
            }
            _ => {}
        }
    }

    fn bar(&self, cx: &App) -> Option<PaneBar> {
        let at = self.at?;
        let snapshot = Daemons::global(cx).snapshot();
        let thread = snapshot.thread(at)?.thread();
        let down = down(at.machine, cx);
        let asking = beside::asking(&thread, down.is_some());
        let word = terminal_pane::bar_word(self.session.as_ref(), down, asking, thread.terminal_hint(self.number));
        let bindings = keys::bindings(cx);
        let works = |command| matches!(command, Command::Terminal | Command::ClosePane);
        let terminals = Showing::global(cx).panes().companions().into_iter();
        let keys = BarKeys {
            back: bindings.key_of(Command::Terminal, works),
            close: bindings.key_of(Command::ClosePane, works),
            several: terminals.filter(|pane| matches!(pane, PaneOf::Terminal(_))).count() > 1,
        };
        let session = self.session.as_ref();
        let parts = |plain| terminal_pane::bar_parts(&word, session, down.is_some(), asking, &keys, plain);
        let parts = parts(true)
            .into_iter()
            .zip(parts(false))
            .map(|(full, short)| BarPart { key: full.key, words: full.words, short: short.words })
            .collect();
        let folder = folder_as_shown(&thread.folder, self.home.as_deref());
        let title = Some(terminal_pane::name(self.number));
        Some(PaneBar { title, detail: Some(folder), parts, asking, ..PaneBar::default() })
    }
}

impl Render for Terminal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = colors_of(cx);
        if colors != self.colors {
            self.colors = colors;
            if let Some(emulator) = &self.emulator {
                emulator.colors(colors);
            }
        }
        let look = Look::global(cx);
        let (well, mono) = (look.tones.well, look.mono.clone());
        let cell = screen::cell(&mono, window);
        let shows = self.session.as_ref().is_some_and(Session::shows_screen);
        let grid = self.emulator.as_ref().filter(|_| shows).map(Emulator::grid);
        let said = self.session.as_ref().and_then(Session::said);
        // The cursor is the shell's, so none shows once the shell has ended.
        let focused = self.focus.is_focused(window) && self.session.as_ref().is_some_and(Session::runs);
        let view = cx.entity();
        let drawn = screen::screen(grid, self.cache.clone(), cell, mono, colors, focused, move |laid_at, room, cx| {
            view.update(cx, |terminal, cx| terminal.laid_out(Laid { origin: laid_at, cell, room }, cx));
        });
        div()
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .bg(well)
            .px(MARGIN)
            .py(UNIT * 3.)
            .text_size(CODE)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|terminal, event, window, cx| terminal.pressed(event, window, cx)),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|terminal, event, window, cx| terminal.pressed(event, window, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|terminal, event, window, cx| terminal.pressed(event, window, cx)),
            )
            .on_mouse_move(cx.listener(|terminal, event, _, cx| terminal.moved(event, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|terminal, event, _, cx| terminal.released(event, cx)))
            .on_mouse_up(MouseButton::Middle, cx.listener(|terminal, event, _, cx| terminal.released(event, cx)))
            .on_mouse_up(MouseButton::Right, cx.listener(|terminal, event, _, cx| terminal.released(event, cx)))
            .on_scroll(cx.listener(|terminal, event, _, cx| terminal.wheeled(event, cx)))
            .child(drawn)
            .children(said.map(|said| parts::instead(said.text, said.fault, cx).absolute().top_0().left_0().right_0()))
    }
}
