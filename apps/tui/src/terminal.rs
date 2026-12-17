//! Only the user's keys, pastes, and mouse actions are typing. The emulator's answers to what the programs ask of a
//! terminal, and its focus reports, go as replies, which reach the programs only from the client whose room the
//! terminal takes.

use crate::click::Clicks;
use crate::companions::{CompanionPane, PaneDrawFacts, PaneSurroundings};
use crate::confirm::Confirm;
use crate::feature::{Answer, Context, Feature, Keyed, Model};
use crate::fit::{columns, cut_end, cut_start, folder_as_shown, one_line};
use crate::frame::Room;
use crate::keys::{Command, Hint, Reach, key_named};
use crate::keys_line::{self, Line, NamedKeys};
use lithium_client::commands::terminal::TerminalAt;
use lithium_client::daemons::{Daemons, NotSent, Ticket};
use lithium_client::data::{
    Foreground, ProgramKind, ProgramState, TerminalEvent, TerminalHint, TerminalId, TerminalNumber, TerminalSize,
    Thread, ThreadId, ThreadState,
};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::terminal::TerminalResponse;
use opentui::input::KeyEvent;
use opentui::native::WrapMode;
use opentui::prelude::*;
use opentui::widget::{EmbeddedTerminalOptions, TerminalData};
use std::cell::Cell;
use std::rc::Rc;

pub(crate) fn status(hint: TerminalHint) -> String {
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

pub(crate) fn label(hint: TerminalHint) -> String {
    format!("terminal {} · {}", hint.number.0, status(hint))
}

/// Program-controlled text belongs in a labelled detail, away from any keys or approval prompts.
pub(crate) fn detail(app: &App, thread: &Thread, hint: TerminalHint) -> Option<String> {
    let activity = thread.reports(hint.number)?;
    let report = activity.primary()?;
    let source = activity.app(report).or_else(|| (!report.id.is_empty()).then_some(report.id.as_str()));
    let text = [source, report.title.as_deref(), report.message.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    (!text.is_empty()).then(|| one_line(app, &text))
}

pub struct BarKeys {
    pub back: Option<String>,
    pub close: Option<String>,
    /// Whether other terminals show beside it, which its back key hides with it.
    pub several: bool,
}

pub struct TerminalFocused(pub TerminalNumber);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scroll {
    PageUp,
    PageDown,
    Top,
    Bottom,
}

pub struct TerminalInput {
    pub thread: ThreadId,
    pub number: TerminalNumber,
    pub bytes: Vec<u8>,
    pub reply: bool,
}

/// A paste counts a key per character. Once something does not fit, everything after it is dropped too, so a key meant
/// to follow it, such as enter, never acts on what came before it alone.
const KEYS_WHILE_OPENING: usize = 256;

/// The emulator is reset rather than made anew for each screen the daemon sends, so focus stays where it was and the
/// programs hear of no change of focus.
const RESET: &[u8] = b"\x1bc";

const FOCUS_REPORTS: [&[u8]; 2] = [b"\x1b[I", b"\x1b[O"];

const OPENING_DROPPED: &str = "the link to the daemon dropped before it opened";

pub struct TerminalPage {
    pub view: View,
    number: TerminalNumber,
    bar: View,
    title: Text,
    status: Text,
    named: NamedKeys,
    area: View,
    said: Text,
    /// Over the top of the terminal while the bar asks whether to close, as a pull request pane puts its question on a
    /// row of its own, since the bar cannot hold the question and its keys at a pane's least width.
    asking: View,
    question: Text,
    room: Room,
    proxy: AppProxy,
    shown: Option<TerminalSession>,
    /// The interface's, by which its bar shows the thread's folder.
    home: Option<String>,
}

struct TerminalSession {
    thread: ThreadId,
    /// Every message the daemon sends of the terminal comes under it, so what an earlier following sent is passed
    /// over. `None` where the daemon could not be asked.
    following: Option<Ticket>,
    terminal: Option<TerminalId>,
    emulator: Option<TerminalView>,
    stage: Stage,
    room: TerminalSize,
    /// Some while the bar asks whether to close.
    closing: Option<Confirm>,
}

impl TerminalSession {
    fn may_run(&self) -> bool {
        matches!(self.stage, Stage::Opening(_) | Stage::Running | Stage::Following)
    }
}

enum Stage {
    Opening(PendingInput),
    Running,
    Following,
    /// `unseen` when the shell exited while the link was down.
    Ended {
        unseen: bool,
    },
    Failed(String),
}

#[derive(Default)]
struct PendingInput {
    typed: Vec<Typing>,
    /// Past [`KEYS_WHILE_OPENING`] once something did not fit, so nothing more is kept.
    count: usize,
}

enum Typing {
    Key(KeyEvent),
    Paste(String),
}

impl PendingInput {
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
    pub fn new(app: &App, number: TerminalNumber, clicks: &Clicks, home: Option<String>) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let status = Text::new(app, "").wrap(WrapMode::None);
        let named = NamedKeys::new(clicks);
        named.clicked_in(&status);
        let bar =
            View::new(app).row().justify(Justify::SpaceBetween).padding_x(1).height(1).child(&title).child(&status);
        let said = Text::new(app, "").padding_x(1).wrap(WrapMode::Word);
        let question = Text::new(app, "").wrap(WrapMode::Word);
        // Below the bar.
        let asking = View::new(app).absolute().z_index(1).position(Edge::Left, 0).position(Edge::Right, 0);
        let asking = asking.position(Edge::Top, 1).padding_x(1).child(&question).visible(false);
        let area = View::new(app).column().grow(1.0).overflow(Overflow::Hidden).child(&said);
        let view = View::new(app).column().grow(1.0).child(&bar).child(&area).child(&asking).visible(false);
        Self {
            view,
            number,
            bar,
            title,
            status,
            named,
            area,
            said,
            asking,
            question,
            proxy: app.proxy(),
            shown: None,
            room: Room::new(0, 0),
            home,
        }
    }

    /// As T3 Code labels them, though the first is named as it was while a thread had one.
    fn name(&self) -> String {
        match self.number {
            TerminalNumber(1) => "terminal".to_owned(),
            TerminalNumber(number) => format!("terminal {number}"),
        }
    }

    /// None while the pane has no columns, as while it is hidden, so the terminal keeps its size rather than shrink
    /// what its programs write to none.
    fn terminal_room(&self) -> Option<TerminalSize> {
        let (cols, rows) = self.room.size();
        (cols > 0).then(|| TerminalSize { cols, rows: rows.saturating_sub(1).max(1) })
    }

    pub fn thread(&self) -> Option<ThreadId> {
        self.shown.as_ref().map(|shown| shown.thread)
    }

    fn following(&self) -> Option<Ticket> {
        self.shown.as_ref().and_then(|shown| shown.following)
    }

    /// Not while the pane has no room, as the shell would take the size it is opened at. One the daemon could not be
    /// asked for fails as the link dropping would have it.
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
        let stage = match following {
            Some(_) => Stage::Opening(PendingInput::default()),
            None => Stage::Failed(OPENING_DROPPED.to_owned()),
        };
        self.shown =
            Some(TerminalSession { thread, following, terminal: None, emulator: None, stage, room, closing: None });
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
        Some(TerminalAt::new(ThreadAt::new(on, shown.thread), self.number))
    }

    pub fn may_run(&self) -> bool {
        self.shown.as_ref().is_some_and(TerminalSession::may_run)
    }

    pub fn ask_to_close(&mut self, app: &App) {
        let Some(shown) = self.shown.as_mut().filter(|shown| shown.may_run()) else { return };
        app.blur();
        shown.closing = Some(Confirm::new("Keep", "End"));
    }

    /// `None` where nothing asks, and the key is the terminal's.
    pub fn answer(&mut self, key: &KeyEvent) -> Option<bool> {
        let shown = self.shown.as_mut()?;
        let closes = shown.closing.as_mut()?.key(key);
        if closes.is_some() {
            shown.closing = None;
        }
        if closes == Some(0) {
            self.focus();
        }
        Some(closes == Some(1))
    }

    /// Call only once the daemon on `on` has said that `thread` is the thread it holds. Follows the terminal it named
    /// before and no other, so it starts none.
    pub fn follow_again(&mut self, thread: ThreadId, on: Machine, cx: &mut dyn Context) {
        let (room, number) = (self.terminal_room(), self.number);
        let Some(shown) = self.shown.as_mut().filter(|shown| shown.thread == thread) else { return };
        let Some(terminal) = shown.terminal.filter(|_| matches!(shown.stage, Stage::Running | Stage::Following)) else {
            return;
        };
        let size = room.unwrap_or(shown.room);
        if let Some(earlier) = shown.following {
            cx.stop_hearing(earlier);
        }
        let at = TerminalAt::new(ThreadAt::new(on, thread), number);
        let following = cx.daemons().follow_terminal(at, terminal, size).ok();
        if let Some(following) = following {
            cx.hear(following);
        }
        (shown.stage, shown.following, shown.room) = (Stage::Following, following, size);
    }

    fn disconnected(&mut self) {
        let Some(shown) = &mut self.shown else { return };
        shown.closing = None;
        if matches!(shown.stage, Stage::Opening(_)) {
            shown.stage = Stage::Failed(OPENING_DROPPED.to_owned());
        }
    }

    /// Returns whether the terminal was opening.
    pub fn key(&mut self, key: &KeyEvent) -> bool {
        let Some(TerminalSession { stage: Stage::Opening(held), .. }) = &mut self.shown else { return false };
        held.keep(Typing::Key(*key), 1);
        true
    }

    /// Once the terminal runs, a paste goes to the emulator instead.
    pub fn paste(&mut self, text: &str) {
        if self.shown.as_ref().is_some_and(|s| s.closing.is_some()) {
            return;
        }
        if let Some(TerminalSession { stage: Stage::Opening(held), .. }) = &mut self.shown {
            held.keep(Typing::Paste(text.to_owned()), text.chars().count());
        }
    }

    pub fn takes(&self, typed: &TerminalInput) -> bool {
        let running = |shown: &TerminalSession| matches!(shown.stage, Stage::Running | Stage::Following);
        let own = typed.number == self.number;
        own && self.shown.as_ref().is_some_and(|shown| {
            shown.thread == typed.thread && running(shown) && (typed.reply || shown.closing.is_none())
        })
    }

    pub fn resized(&mut self) -> Option<TerminalSize> {
        let room = self.terminal_room()?;
        let shown = self.shown.as_mut().filter(|shown| matches!(shown.stage, Stage::Running))?;
        if shown.room == room {
            return None;
        }
        shown.room = room;
        Some(room)
    }

    /// Only what its following is answered.
    pub fn take(&mut self, app: &App, said: TerminalResponse) {
        let Some(shown) = self.shown.as_mut() else { return };
        match said {
            TerminalResponse::Event(TerminalEvent::Screen { terminal, size, screen }) => {
                shown.terminal = Some(terminal);
                let emulator = match &shown.emulator {
                    Some(emulator) => {
                        fit(emulator, size);
                        emulator.write(RESET);
                        emulator.clone()
                    }
                    None => {
                        let emulator = emulator(app, &self.proxy, shown.thread, self.number, size);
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
                        let typed = TerminalInput { thread: shown.thread, number: self.number, bytes, reply: false };
                        // Fails only once the app has ended.
                        let _ = self.proxy.send(typed);
                    }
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
                let unseen = matches!(shown.stage, Stage::Following);
                shown.stage = Stage::Ended { unseen };
                shown.closing = None;
                // So keys go to the app, ctrl+c among them, and none to a shell that is gone.
                if let Some(emulator) = &shown.emulator {
                    emulator.focusable(false);
                }
            }
            TerminalResponse::Failed(reason) => {
                shown.stage = Stage::Failed(reason);
                shown.closing = None;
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
        let rows = |rows: u32| i32::try_from(rows).unwrap_or(i32::MAX);
        match scroll {
            Scroll::PageUp => drop(emulator.scroll_by(-rows(viewport.visible))),
            Scroll::PageDown => drop(emulator.scroll_by(rows(viewport.visible))),
            Scroll::Top => drop(emulator.scroll_by(-rows(viewport.total))),
            Scroll::Bottom => drop(emulator.scroll_to_bottom()),
        }
    }

    /// Focusing what has focus already tells the programs nothing.
    pub fn focus(&self) {
        if self.shown.as_ref().is_some_and(|s| s.closing.is_some()) {
            return;
        }
        if let Some(emulator) = self.shown.as_ref().and_then(|shown| shown.emulator.as_ref()) {
            emulator.focus();
        }
    }

    pub fn has_focus(&self) -> bool {
        let emulator = self.shown.as_ref().and_then(|shown| shown.emulator.as_ref());
        emulator.is_some_and(TerminalView::is_focused)
    }

    pub fn retheme(&self, app: &App) {
        let Some(emulator) = self.shown.as_ref().and_then(|shown| shown.emulator.as_ref()) else { return };
        let theme = app.theme();
        let osc = |number: u8, color: Color| {
            format!("\x1b]{number};rgb:{:02x}/{:02x}/{:02x}\x1b\\", color.r, color.g, color.b)
        };
        emulator.write(osc(10, theme.foreground) + &osc(11, theme.background) + &osc(12, theme.cursor));
    }

    pub fn draw(&self, app: &App, folder: &str, thread: &Thread, down: Option<&str>, keys: &BarKeys, lit: bool) {
        let theme = app.theme();
        // `None` while its pane waits for room or for the daemon to open it.
        let shown = self.shown.as_ref();
        let closing = shown.is_some_and(|shown| shown.closing.is_some());
        let asking = thread.state() == ThreadState::Asking && down.is_none();
        let word = match (shown.map(|shown| &shown.stage), down) {
            (_, Some(down)) => down.to_owned(),
            (_, None) if asking => "asking".to_owned(),
            (Some(Stage::Ended { unseen }), None) => {
                if *unseen { "ended while disconnected" } else { "shell exited" }.to_owned()
            }
            (_, None) => status(thread.terminal_hint(self.number)),
        };
        let close = keys.close.as_ref().filter(|_| shown.is_some_and(TerminalSession::may_run) && down.is_none());
        let name = self.name();
        let named = |plain: bool| {
            let back = match (asking, plain, keys.several) {
                (true, true, _) => "answer in thread",
                (true, false, _) => "answer",
                (false, true, false) => "hide terminal",
                (false, true, true) => "hide terminals",
                (false, false, _) => "hide",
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
        // The 4 is the bar's margins and a gap.
        let plain = Some(named(true)).filter(|parts| columns(app, &said(parts)) + columns(app, &name) + 4 <= width);
        let choice = shown.and_then(|shown| shown.closing.as_ref());
        let hints = choice.map(Confirm::hints);
        let parts = match &hints {
            Some(hints) => hints.iter().map(|hint| (hint.to_string(), None)).collect(),
            None => plain.unwrap_or_else(|| named(false)),
        };
        let said = said(&parts);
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
        // The bar's margins.
        let status = cut_end(app, &said, width.saturating_sub(2));
        let pressed = parts.iter().map(|(part, key)| (part.as_str(), key.and_then(|key| key_named(key))));
        let line = if let (Some(choice), Some(hints)) = (choice, &hints) {
            let choices = &parts[..choice.labels().len()];
            choice.visible(
                columns(app, &choices.iter().map(|(text, _)| text.as_str()).collect::<Vec<_>>().join(" · ")) + 2
                    <= width,
            );
            Line::naming(app, 0, &hints.iter().collect::<Vec<_>>(), columns(app, &status))
        } else {
            Line::of(app, 0, pressed, columns(app, &status))
        };
        self.named.show(vec![line]);
        // Keys are not lit on the warning's fill, where only one color reads.
        let (quiet, lit) = match asking || closing {
            true => (foreground, vec![Span::from(status.clone())]),
            false => (theme.muted, keys_line::lit_in(&status, &said, &keys, foreground)),
        };
        let room = width.saturating_sub(4 + columns(app, &status));
        let folder = one_line(app, folder);
        let question = format!("Close {name}? This stops what runs in it and clears its history.");
        self.asking.visible(closing).bg(background);
        self.question.fg(foreground).set_text(question);
        // `2..`: a column of the folder and the ellipsis that marks the cut.
        let title = match room.checked_sub(columns(app, &name) + columns(app, " · ")) {
            Some(left @ 2..) => format!("{name} · {}", cut_start(app, &folder, left)),
            _ => cut_end(app, &name, room),
        };
        self.bar.bg(background);
        self.title.fg(foreground).set_text(title);
        self.status.fg(quiet).set_text(lit);
        let (said, color) = match shown.map(|shown| &shown.stage) {
            Some(Stage::Opening(_)) => ("Opening the terminal…".to_owned(), theme.muted),
            Some(Stage::Failed(reason)) => (format!("No terminal: {}", one_line(app, reason)), theme.error),
            Some(Stage::Running | Stage::Following | Stage::Ended { .. }) | None => (String::new(), theme.foreground),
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

    fn focus(&self, _app: &App) {
        TerminalPage::focus(self);
    }

    fn answer(&mut self, _app: &App, key: &KeyEvent, around: &mut PaneSurroundings) -> bool {
        let Some(closes) = TerminalPage::answer(self, key) else { return false };
        let close = self.at(around.model().on()).filter(|_| closes);
        if close.is_some_and(|close| around.daemons().close_terminal(close).is_ok()) {
            around.close();
        }
        true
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
        let works = |command| match command {
            Command::TerminalClose => true,
            command => drawing.works(command),
        };
        let bindings = drawing.keys.borrow();
        let keys = BarKeys {
            back: bindings.key_of(Command::Terminal, works),
            close: bindings.key_of(Command::TerminalClose, works),
            several: drawing.terminals > 1,
        };
        let down = model.down(model.on()).or_else(|| (!model.reachable()).then_some("refreshing"));
        TerminalPage::draw(self, app, &folder, &thread, down, &keys, model.has_keys());
    }

    fn released(&mut self, around: &mut PaneSurroundings) {
        self.leave(around);
    }
}

impl Feature for TerminalPage {
    fn available(&self, _app: &App, command: Command, _model: &Model) -> bool {
        match command {
            Command::TerminalClose => true,
            // Where there is no history to scroll through, as while a program fills the screen, the key is its own.
            Command::TerminalScroll(_) => self.has_history(),
            _ => false,
        }
    }

    fn run(&mut self, app: &App, command: Command, cx: &mut dyn Context) {
        match command {
            Command::TerminalClose => {
                let model = cx.model();
                let (on, reachable) = (model.on(), model.reachable());
                // One that has ended closes at once, as T3 Code closes it once its shell exits.
                if !self.may_run() {
                    // Its history goes with it, as the question for one that runs says.
                    if let Some(close) = self.at(on).filter(|_| reachable) {
                        let _ = cx.daemons().close_terminal(close);
                    }
                    cx.close();
                } else if reachable {
                    self.ask_to_close(app);
                }
            }
            Command::TerminalScroll(scroll) => self.scroll(scroll),
            _ => {}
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
        app.press("alt+t");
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
        let (app, sent) = opened(30);

        app.type_text("ls");
        for key in ["enter", "ctrl+c", "esc", "alt+l", "alt+c", "tab"] {
            app.press(key);
        }
        output(&app, b"\x1b[6n");
        // Twice: the reply is handed on as the output is taken, and reaches the screen a step after.
        settled(&app);
        settled(&app);

        let expected: Vec<(Vec<u8>, bool)> = [&b"l"[..], b"s", b"\r", b"\x03", b"\x1b", b"\x1bl", b"\x1bc", b"\t"]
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
        app.press("alt+t");
        let asked = sent.borrow().iter().find_map(|message| match message {
            ClientMessage::OpenTerminal(request::OpenTerminal { size, .. }) => Some(*size),
            _ => None,
        });
        terminal(&app, 1, screen(asked.expect("the terminal was asked for"), LISTED));
        settled(&app);

        app.type_text("ls");
        app.press("alt+o");
        app.type_text("Half typed");
        let in_thread = settled(&app);
        let typed_before = typed(&sent);
        app.press("ctrl+alt+o");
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
        app.press("alt+t");
        app.press("alt+t");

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
        let (app, sent) = showing(COVERED, 30, earlier());

        app.press("alt+t");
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

            app.press("alt+t");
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

        app.press("alt+t");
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

        app.press("alt+t");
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
        app.press("alt+t");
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
        rebind(r#"[{"key": "f5", "command": "terminal.close"}]"#);
        let (app, sent) = opened(30);

        app.press("f5");
        app.paste("2\r");
        app.press("enter");
        settled(&app);
        let kept = sent.borrow().clone();
        app.press("f5");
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
    fn terminals_shown_together_each_open_at_the_size_they_share_and_hidden_together_are_only_left() {
        let (app, sent) = showing(200, 30, earlier());
        for number in [1, 2] {
            app.proxy()
                .send(event(ThreadEvent::Terminal { number: TerminalNumber(number), running: true, activity: None }))
                .unwrap();
        }
        settled(&app);
        app.press("alt+t");
        settled(&app);
        let shown = sent.borrow().clone();
        for (following, size) in [1, 2].into_iter().zip(sizes(&sent)) {
            terminal(&app, following, screen(size, LISTED));
        }
        settled(&app);
        app.press("alt+t");
        settled(&app);

        let opened = shown.iter().filter_map(|message| match message {
            ClientMessage::OpenTerminal(request::OpenTerminal { number, size, .. }) => Some((*number, *size)),
            _ => None,
        });
        let half = TerminalSize { cols: 45, rows: 29 };
        assert_eq!(opened.collect::<Vec<_>>(), [(TerminalNumber(1), half), (TerminalNumber(2), half)]);
        let leave = |nth| ClientMessage::LeaveStream(request::LeaveStream { stream: following(nth) });
        assert_eq!(sent.borrow()[shown.len()..], [leave(1), leave(2)], "{:?}", sent.borrow());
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
        app.press("alt+t");
        settled(&app);
        for (following, size) in [1, 2, 3].into_iter().zip(sizes(&sent)) {
            terminal(&app, following, screen(size, LISTED));
        }
        settled(&app);
        // From terminal 3 back to terminal 1, whose pane is beside the thread's.
        app.press("ctrl+alt+o");
        app.press("ctrl+alt+o");
        app.press("alt+x");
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
        app.press("alt+r");
        app.type_text("change contents");
        app.press("enter");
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
