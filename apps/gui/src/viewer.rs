//! A file a thread names, read-only, in a pane beside the thread, as the terminal interface's viewer shows it: Source,
//! its lines numbered and colored as its language says, or a Markdown file's Preview, rendered as a reply is, at full
//! width or a readable line length; find; and the user's own editor at the line in sight. What it shows, what each
//! key does and every word it says are the client library's, in [`lithium_client::viewer`]. The file is read on the
//! thread's machine, through the client, since the daemon may run on another.

mod finding;
mod preview;
mod selecting;
mod source;

use crate::daemons::Daemons;
use crate::feature::{Ask, BarPart, Heard, KeyState, PaneBar, View, Word};
use crate::keys::{self, Command, Hint, entry_of};
use crate::look::{LINE, Look, MARGIN};
use crate::shown::Showing;
use finding::Find;
use gpui::{
    App, ClipboardItem, Context, EventEmitter, FocusHandle, InteractiveElement, IntoElement, Keystroke, MouseButton,
    ParentElement, Render, Styled, Subscription, Window, div,
};
use gpui_component::input::Copy;
use lithium_client::client::{Notice, Outcome, Part, Ticket};
use lithium_client::conversation::links::{local, within};
use lithium_client::daemons::NotSent;
use lithium_client::keys::{PaneKeys, Reach};
use lithium_client::link::{DROPPED, UNREACHED};
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::panes::FileId;
use lithium_client::response::Response;
use lithium_client::response::files::FilesResponse;
use lithium_client::viewer::{self, Does, FileText, Read, Scroll, Standing};
use preview::Preview;
use source::Source;

enum State {
    Reading,
    Read(FileText),
    Refused(String),
}

pub struct Viewer {
    id: FileId,
    focus: FocusHandle,
    state: State,
    /// The latest read, until it is answered.
    asked: Option<Ticket>,
    /// The line a link named, counted from one, marked once read.
    line: Option<u32>,
    /// Source shows, where Preview is offered.
    source: bool,
    /// Preview's width as the user chose it in this pane; until then, the thread width preference in force.
    readable: Option<bool>,
    find: Option<Find>,
    rows: Source,
    /// Of a Markdown file, once read.
    preview: Option<Preview>,
    _focused: Subscription,
}

impl EventEmitter<Ask> for Viewer {}

impl Viewer {
    /// Of the file, read as the pane opens.
    pub fn new(id: FileId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        // The shell gives the pane the keys by focusing its one handle; while find is up, they are find's.
        let focused = cx.on_focus(&focus, window, |viewer, window, cx| {
            if let Some(find) = &viewer.find {
                window.focus(&find.focus(cx), cx);
            }
        });
        let mut viewer = Self {
            id,
            focus,
            state: State::Reading,
            asked: None,
            line: None,
            source: false,
            readable: None,
            find: None,
            rows: Source::new(cx),
            preview: None,
            _focused: focused,
        };
        viewer.read(cx);
        viewer
    }

    /// The thread its file is read through, whose machine has it: the one beside the thread shown that it is known
    /// by, and else the thread shown.
    fn thread(&self, cx: &App) -> Option<ThreadAt> {
        self.id.by().or(Showing::global(cx).page().thread())
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.thread(cx) else { return };
        let daemons = Daemons::global(cx);
        let machines = daemons.snapshot().machines();
        let up = machines.into_iter().any(|state| state.machine == thread.machine && state.down.is_none());
        self.asked = daemons.client().filter(|_| up).map(|client| client.read_file(thread, self.id.path()));
        if self.asked.is_none() {
            self.not_read(if up { DROPPED } else { UNREACHED }, cx);
        }
    }

    fn not_read(&mut self, why: &str, cx: &mut Context<Self>) {
        self.state = State::Refused(viewer::refused(why));
        cx.notify();
    }

    /// Only the latest request's answer is taken. One that failed leaves no earlier read in place, since the file may be
    /// gone.
    fn answered(&mut self, outcome: &Outcome, cx: &mut Context<Self>) {
        let said = match outcome {
            Outcome::Response(Response::Files(FilesResponse::File(read))) => read.as_deref().map_err(String::as_str),
            Outcome::Dropped => Err(DROPPED),
            Outcome::NotSent(NotSent::Down) => Err(UNREACHED),
            Outcome::NotSent(_) => Err(DROPPED),
            _ => return,
        };
        self.asked = None;
        let text = match said {
            Ok(text) => text,
            Err(why) => return self.not_read(why, cx),
        };
        let file = FileText::new(text);
        let path = self.id.path();
        self.rows.read(&file, &path, cx);
        self.preview = match self.preview.take() {
            Some(mut preview) if file.formatted() => {
                preview.read(&file, cx);
                Some(preview)
            }
            None if file.formatted() && viewer::is_markdown(&path) => Some(Preview::new(&file, cx)),
            _ => None,
        };
        self.state = State::Read(file);
        if let Some(line) = self.line {
            self.rows.bring((line as usize).saturating_sub(1));
        }
        self.search(cx);
        cx.notify();
    }

    /// What is selected in Source, as the file has it.
    fn selected(&self, cx: &App) -> Option<String> {
        Some(self.file()?.text()[self.rows.chosen(cx)?].to_owned())
    }

    fn file(&self) -> Option<&FileText> {
        match &self.state {
            State::Read(file) => Some(file),
            _ => None,
        }
    }

    fn previewing(&self) -> Option<&Preview> {
        self.preview.as_ref().filter(|_| !self.source && self.file().is_some())
    }

    fn readable(&self, cx: &App) -> bool {
        self.readable.unwrap_or_else(|| crate::preferences::in_force(cx).readable_line_length.unwrap_or(true))
    }

    fn standing(&self, cx: &App) -> Standing {
        let file = self.file();
        Standing {
            finding: self.find.is_some(),
            read: file.is_some(),
            searchable: file.is_some_and(FileText::searchable),
            previews: self.preview.is_some() && file.is_some(),
            source: self.source,
            readable: self.readable(cx),
            edits: Showing::global(cx).machine() == Machine::HERE,
        }
    }

    /// As a link names one: marked, and brought into sight in Source.
    fn show_line(&mut self, line: u32, cx: &mut Context<Self>) {
        self.source = true;
        self.line = Some(line);
        if self.file().is_some() {
            self.rows.bring((line as usize).saturating_sub(1));
        }
        cx.notify();
    }

    /// The line named where it shows, else the first shown.
    fn line_in_sight(&self, cx: &App) -> u32 {
        let Some(file) = self.file() else { return self.line.unwrap_or(1) };
        if let Some(preview) = self.previewing() {
            return preview.line_in_sight(file, cx);
        }
        let named = self.line.filter(|line| self.rows.shows_whole((*line as usize).saturating_sub(1)));
        named.unwrap_or(u32::try_from(self.rows.top() + 1).unwrap_or(u32::MAX))
    }

    fn scroll(&self, scroll: Scroll) {
        match self.previewing() {
            Some(preview) => preview.scroll(scroll),
            None => self.rows.scroll(scroll),
        }
    }

    fn act(&mut self, does: Does, window: &mut Window, cx: &mut Context<Self>) {
        match does {
            Does::Close => cx.emit(Ask::Close),
            Does::ReadAgain => self.read(cx),
            Does::Switch => self.source = !self.source,
            Does::Width => self.readable = Some(!self.readable(cx)),
            Does::Edit => {
                if self.thread(cx).is_some() {
                    crate::opener::edit(self.id, self.line_in_sight(cx), cx);
                }
            }
            Does::Scroll(scroll) => self.scroll(scroll),
            Does::EndFind => {
                self.find = None;
                window.focus(&self.focus, cx);
            }
            Does::Step(forward) => self.step(forward),
        }
        cx.notify();
    }

    /// Opens find in Source, at the line in sight, with the keys. A file too large to search has none.
    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.file().is_some_and(|file| !file.searchable()) {
            return;
        }
        if self.previewing().is_some() {
            self.rows.bring_to_top((self.line_in_sight(cx) as usize).saturating_sub(1));
        }
        self.source = true;
        let find = self.find.get_or_insert_with(|| Find::new(window, cx));
        window.focus(&find.focus(cx), cx);
        self.search(cx);
        cx.notify();
    }

    /// What find holds looked for afresh, from the first match at or after the top line shown.
    fn search(&mut self, cx: &mut Context<Self>) {
        let (Some(find), State::Read(file)) = (&mut self.find, &self.state) else { return };
        find.search(file, self.rows.top(), cx);
        self.bring_match();
    }

    fn step(&mut self, forward: bool) {
        let (Some(find), State::Read(file)) = (&mut self.find, &self.state) else { return };
        find.finding.step(file, forward);
        self.bring_match();
    }

    /// Unless it shows already, whole.
    fn bring_match(&mut self) {
        let (Some(find), Some(file)) = (&self.find, self.file()) else { return };
        if let Some(line) = find.finding.line(file).filter(|line| !self.rows.shows_whole(*line)) {
            self.rows.bring(line);
        }
    }
}

impl View for Viewer {
    /// Its find is its own, as the page's is the page's.
    fn available(&self, command: Command, cx: &App) -> bool {
        command == Command::Find && Showing::global(cx).page().thread().is_some()
    }

    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if command == Command::Find {
            self.open_find(window, cx);
        }
    }

    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(press) = keys::press(keystroke, false) else { return false };
        let Some(does) = viewer::does(&press, &self.standing(cx)) else { return false };
        self.act(does, window, cx);
        true
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        let pane = PaneKeys { kind: Reach::FILE, ending: None, holds_keys: self.find.is_some(), running: false };
        KeyState { pane: Some(pane), ..KeyState::default() }
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        let bindings = keys::bindings(cx);
        let [find, threads, next] = [Command::Find, Command::Threads, Command::NextPane]
            .map(|command| bindings.hint(command, entry_of(command).hint, |_| true));
        viewer::hints(&self.standing(cx), find, threads, next)
    }

    /// The file named from its thread's folder where it is inside it, and its machine where that is another than the
    /// thread shown's, as the terminal's bar names them.
    fn bar(&self, cx: &App) -> Option<PaneBar> {
        let path = self.id.path();
        let snapshot = Daemons::global(cx).snapshot();
        let folder = self.thread(cx).and_then(|thread| snapshot.thread(thread)).map(|of| of.thread().folder.clone());
        let title = folder.as_deref().map_or(path.as_str(), |folder| within(folder, &path)).to_owned();
        let on = self.id.by().and_then(|by| snapshot.machines().into_iter().find(|state| state.machine == by.machine));
        let on = on.map(|state| state.name);
        let down = Daemons::global(cx).down_word(Showing::global(cx).machine(), cx).map(|(word, _)| word);
        let read = match &self.state {
            State::Reading => Read::Reading,
            State::Refused(_) => Read::Refused,
            State::Read(file) => Read::Lines(file.count()),
        };
        let status = viewer::status(read, &self.standing(cx), on.as_deref(), down);
        let parts = (!status.is_empty()).then(|| BarPart { key: None, words: status.clone(), short: status });
        Some(PaneBar { title: Some(title), detail: None, parts: parts.into_iter().collect(), asking: false })
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) if self.asked == Some(*ticket) => {
                self.answered(outcome, cx);
            }
            Heard::Word(Word::ShowLine(id, line)) if *id == self.id => self.show_line(*line, cx),
            Heard::Word(Word::Edited(path)) => {
                let here = self.id.machine(Showing::global(cx).machine()) == Machine::HERE;
                if here && local(&self.id.path()) == *path {
                    self.read(cx);
                }
            }
            Heard::Word(Word::Preferences)
            | Heard::Notice(Notice::Changed(Part::Machines | Part::Group | Part::List))
            | Heard::Link => cx.notify(),
            _ => {}
        }
    }
}

impl Render for Viewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let body = match &self.state {
            State::Reading => said(viewer::READING, colors.muted),
            State::Refused(why) => said(why.clone(), colors.error),
            State::Read(_) => match self.previewing() {
                Some(preview) => preview.render(self.readable(cx), cx).into_any_element(),
                None => self.rows.render(window, cx).into_any_element(),
            },
        };
        let find = self.find.as_ref().map(|find| find.line(cx));
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|viewer, _, window, cx| {
                    if !viewer.focus.contains_focused(window, cx) {
                        window.focus(&viewer.focus, cx);
                    }
                }),
            )
            // The window's copy trims what it copies, which would take a selected line's indent and last line break;
            // Source's selection is copied as the file has it.
            .on_action(cx.listener(|viewer, _: &Copy, _, cx| match viewer.selected(cx) {
                Some(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                None => cx.propagate(),
            }))
            .child(div().flex_1().min_h_0().child(body))
            .children(find)
    }
}

/// What shows in the file's place while it is not read: muted while it is read, and in the error color where it
/// could not be.
fn said(text: impl Into<gpui::SharedString>, color: gpui::Hsla) -> gpui::AnyElement {
    div().p(MARGIN).line_height(LINE).text_color(color).child(text.into()).into_any_element()
}
