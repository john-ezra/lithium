//! The Git actions dialog, Alt+G: where the page's thread's folder stands, the action Enter takes, a commit to review
//! with the files it takes, a push and a pull request, each run by the thread's daemon. What it shows, what each key
//! does and which action runs are the client library's, in [`lithium_client::git_actions`], as the terminal
//! interface's are; this draws it, holds the commit message, and asks the shell to confirm an action on the default
//! branch.

use crate::daemons::{Daemons, Link};
use crate::dialog;
use crate::feature::{Ask, Confirmation, Feature, Heard, KeyState, Opening, Place, View};
use crate::keys::{self, Command, DialogKind, Hint, Owner};
use crate::look::{self, HAIRLINE, LINE, Look, MARGIN, SMALL, UNIT};
use crate::shown::Showing;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, Keystroke, ParentElement, Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled,
    Window, div, px,
};
use gpui_component::input::{Textarea, TextareaState};
use lithium_client::agents::thread_title;
use lithium_client::client::{Notice, Outcome as Came, Ticket};
use lithium_client::data::GitAct;
use lithium_client::git_actions::{self, GitActions, Outcome, Pending, Read, Said};
use lithium_client::group::GroupKey;
use lithium_client::keys::{Key, Press};
use lithium_client::local::{folder_as_shown, home};
use lithium_client::machine::{ProjectAt, ThreadAt};
use lithium_client::response::Response;
use lithium_client::response::git::GitResponse;

/// The most the rows run down before they scroll.
const TALL: gpui::Pixels = px(520.);
/// The names of the folder's lines and the keys of the menu, in a column of their own.
const NAMES: gpui::Pixels = px(64.);

pub struct Actions {
    focus: FocusHandle,
    message: Entity<TextareaState>,
    scroll: ScrollHandle,
    /// The thread whose folder it shows, as the page showed it when put up.
    thread: Option<ThreadAt>,
    actions: GitActions,
    /// The reading of where the folder stands still heard: its answer, then the second a fetch may give.
    asked: Option<Ticket>,
    running: Option<Ticket>,
    /// An action on the default branch, asked of the user through the shell.
    pending: Option<Pending>,
    /// In a review, whether the keys are on the files rather than the message.
    on_files: bool,
    /// Whether the file under the cursor is to scroll into view when next drawn.
    follow: bool,
    home: Option<String>,
}

impl Actions {
    /// Whether the thread's daemon is linked and follows it, so that it can be asked anything.
    fn reachable(&self, cx: &App) -> bool {
        let daemons = Daemons::global(cx);
        let follows = self.thread.and_then(|at| daemons.snapshot().thread(at)).is_some_and(|of| of.follows());
        daemons.link() == Link::Linked && follows
    }

    fn read_status(&mut self, cx: &mut Context<Self>) {
        let (Some(at), Some(client)) = (self.thread, Daemons::global(cx).client()) else {
            self.actions.read_asked(false);
            return;
        };
        self.asked = Some(client.git_status(at));
        self.actions.read_asked(true);
    }

    fn act(&mut self, act: GitAct, cx: &mut Context<Self>) {
        let (Some(at), Some(client)) = (self.thread.filter(|_| self.reachable(cx)), Daemons::global(cx).client())
        else {
            self.actions.act_asked(false);
            return;
        };
        self.running = Some(client.act_on_git(at, act));
        self.actions.act_asked(true);
    }

    /// A press, as a key or a click gives it: the review's field opens and closes with the review, and what the press
    /// asks is done.
    fn press(&mut self, press: &Press, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let reviewing = self.actions.reviewing();
        let message = self.message.read(cx).value().to_string();
        let reachable = self.reachable(cx);
        let outcome = self.actions.key(press, reachable, self.on_files, &message);
        self.follow = true;
        match (reviewing, self.actions.reviewing()) {
            (false, true) => {
                self.on_files = false;
                self.message.read(cx).focus_handle(cx).focus(window, cx);
            }
            (true, false) => {
                self.message.update(cx, |input, cx| input.set_value("", window, cx));
                self.on_files = true;
                self.focus.focus(window, cx);
            }
            _ => {}
        }
        let took = match outcome {
            Outcome::Took => true,
            Outcome::Passed => false,
            Outcome::Back => {
                cx.emit(Ask::Close);
                true
            }
            Outcome::Tab => {
                self.on_files = !self.on_files;
                match self.on_files {
                    true => self.focus.focus(window, cx),
                    false => self.message.read(cx).focus_handle(cx).focus(window, cx),
                }
                true
            }
            Outcome::Confirm(pending) => {
                let (question, says, continues) = pending.words();
                let unavailable = pending.unavailable(self.actions.status());
                let says = [Some(says), unavailable, Some(continues)].into_iter().flatten();
                let choices = pending.choices(self.actions.status());
                cx.emit(Ask::Confirm(Confirmation::new(question, says.collect::<Vec<_>>().join("\n\n"), choices)));
                self.pending = Some(pending);
                true
            }
            Outcome::Act(act) => {
                self.act(act, cx);
                true
            }
        };
        cx.notify();
        took
    }

    /// A click does what the key it names does.
    fn pressed(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(key) = Key::parse(key) {
            self.press(&Press::of(key), window, cx);
        }
    }

    /// A click on a file of the review takes it in or leaves it out, as Space does.
    fn clicked_file(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.actions.point(at) {
            self.on_files = true;
            self.focus.focus(window, cx);
            self.pressed("space", window, cx);
        }
    }

    fn heard_answer(&mut self, ticket: Ticket, came: &Came, last: bool, cx: &mut Context<Self>) {
        if Some(ticket) == self.asked {
            match came {
                Came::Response(Response::Git(GitResponse::Status(read))) => self.actions.read_answered(read.clone()),
                Came::Dropped => self.actions.read_dropped(),
                _ => {}
            }
            if last {
                self.asked = None;
                self.actions.read_let_go();
            }
            return cx.notify();
        }
        if Some(ticket) != self.running {
            return;
        }
        match came {
            Came::Response(Response::Git(GitResponse::Progress(step))) => self.actions.progressed(step.clone()),
            Came::Response(Response::Git(GitResponse::Acted(ended))) => {
                self.actions.acted(ended.clone());
                self.running = None;
                if self.reachable(cx) {
                    self.read_status(cx);
                }
            }
            Came::Dropped => {
                self.actions.act_dropped();
                self.running = None;
            }
            _ => {}
        }
        cx.notify();
    }
}

impl EventEmitter<Ask> for Actions {}

impl View for Actions {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Actions)];

    /// Of a thread in a project, as the terminal's.
    fn available(&self, _command: Command, cx: &App) -> bool {
        let Some(at) = Showing::global(cx).page().thread() else { return false };
        let snapshot = Daemons::global(cx).snapshot();
        let Some(of) = snapshot.thread(at) else { return false };
        let project = ProjectAt::new(at.machine, of.thread().project);
        snapshot.group_of(project) != Some(GroupKey::NoProject)
    }

    fn run(&mut self, _command: Command, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = Showing::global(cx).page().thread() else { return };
        let daemons = Daemons::global(cx);
        let follows = daemons.snapshot().thread(at).is_some_and(|of| of.follows());
        if daemons.link() == Link::Linked && follows {
            cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Actions)));
        }
    }

    /// Of the page's thread. Another thread's action, though it runs on, is no longer heard; the same thread's is told of
    /// once it ends.
    fn opened(&mut self, _opening: &Opening, window: &mut Window, cx: &mut Context<Self>) {
        let shown = Showing::global(cx).page().thread();
        if self.thread != shown {
            (self.thread, self.actions, self.running) = (shown, GitActions::default(), None);
        }
        self.actions.put_away();
        (self.pending, self.on_files, self.scroll) = (None, true, ScrollHandle::new());
        self.message.update(cx, |input, cx| input.set_value("", window, cx));
        self.read_status(cx);
        cx.notify();
    }

    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.on_files = !self.message.read(cx).focus_handle(cx).is_focused(window);
        let Some(press) = keys::press(keystroke, false) else { return false };
        self.press(&press, window, cx)
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        self.actions.hints(self.reachable(cx), self.on_files)
    }

    /// Its key puts it away again.
    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState { opened_by: Some(Command::Git), ..KeyState::default() }
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        match self.actions.reviewing() && !self.on_files {
            true => Some(self.message.read(cx).focus_handle(cx)),
            false => Some(self.focus.clone()),
        }
    }

    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Answered { ticket, outcome, last }) => self.heard_answer(*ticket, outcome, *last, cx),
            Heard::Notice(Notice::Thread(at)) if Some(*at) == self.thread => cx.notify(),
            Heard::Link => cx.notify(),
            Heard::Confirmed(choice) => {
                let Some(pending) = self.pending.take() else { return };
                let reachable = self.reachable(cx);
                if let Some(act) = self.actions.confirmed(&pending, choice, reachable) {
                    self.act(act, cx);
                }
                self.focus.focus(window, cx);
                cx.notify();
            }
            _ => {}
        }
    }
}

impl Feature for Actions {
    const PLACE: Place = Place::Dialog;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let message =
            cx.new(|cx| TextareaState::new(window, cx).placeholder(git_actions::MESSAGE_ASKS).auto_grow(3, 8));
        Self {
            focus: cx.focus_handle(),
            message,
            scroll: ScrollHandle::new(),
            thread: None,
            actions: GitActions::default(),
            asked: None,
            running: None,
            pending: None,
            on_files: true,
            follow: false,
            home: home().map(|home| home.to_string_lossy().into_owned()),
        }
    }
}

impl Render for Actions {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.actions.reviewing() {
            self.on_files = !self.message.read(cx).focus_handle(cx).is_focused(window);
        }
        let colors = Look::global(cx).colors;
        let snapshot = Daemons::global(cx).snapshot();
        let thread = self.thread.and_then(|at| snapshot.thread(at)).map(|of| of.thread());
        let title = thread.as_ref().map_or_else(String::new, |thread| look::one_line(&thread_title(thread)));
        let state = match Daemons::global(cx).link() {
            Link::Down(reason) => reason,
            _ => self.actions.state().to_owned(),
        };
        let heading = format!("{} · {title}", self.actions.heading());
        let mut rows: Vec<AnyElement> = Vec::new();
        let folder = thread.as_ref().map(|thread| folder_as_shown(&thread.folder, self.home.as_deref()));
        rows.push(pair("Folder", look::one_line(&folder.unwrap_or_default()), None, cx).into_any_element());
        match self.actions.read() {
            Read::Reading => {}
            Read::Unavailable(reason) => {
                let said = format!("{} {}", git_actions::UNAVAILABLE, look::one_line(reason));
                rows.push(line(said).text_color(colors.error).into_any_element());
            }
            Read::Known(status) => {
                let warning = status.default_branch.then_some(git_actions::DEFAULT_BRANCH);
                let standing = look::one_line(&git_actions::standing(status));
                rows.push(pair("Branch", standing, warning, cx).into_any_element());
            }
        }
        rows.push(gap());
        if self.actions.reviewing() {
            rows.push(line(git_actions::REVIEW).text_color(colors.muted).into_any_element());
            rows.push(gap());
        } else {
            for (at, row) in self.actions.menu().into_iter().enumerate() {
                let key = row.key;
                let item = div()
                    .id(("menu", at))
                    .px(MARGIN)
                    .flex()
                    .gap(UNIT * 4.)
                    .line_height(LINE)
                    .text_color(if row.enabled { colors.foreground } else { colors.muted })
                    .child(div().w(NAMES).flex_none().child(row.key))
                    .child(div().flex_none().child(row.label))
                    .child(div().flex_1().min_w_0().truncate().text_right().child(row.said))
                    .when(row.enabled, |item| {
                        item.cursor_pointer()
                            .hover(|item| item.bg(colors.highlight))
                            .on_click(cx.listener(move |this, _, window, cx| this.pressed(key, window, cx)))
                    });
                rows.push(item.into_any_element());
            }
            if self.actions.status().is_some() {
                rows.push(gap());
            }
        }
        if let Some(files) = self.actions.files(self.on_files) {
            let heading = div()
                .px(MARGIN)
                .flex()
                .justify_between()
                .line_height(LINE)
                .text_color(colors.muted)
                .child(files.heading)
                .child(files.sums);
            rows.push(heading.into_any_element());
            if files.rows.is_empty() {
                rows.push(line("none").into_any_element());
            }
            let cursor = self.actions.cursor(self.on_files);
            let first = rows.len();
            for (at, file) in files.rows.into_iter().enumerate() {
                let left_out = file.included == Some(false);
                let check = file.included.map(|included| {
                    div()
                        .size(UNIT * 3.)
                        .flex_none()
                        .border(HAIRLINE)
                        .border_color(if included { colors.accent } else { colors.muted })
                        .when(included, |check| check.bg(colors.fill))
                });
                let row = div()
                    .id(("file", at))
                    .px(MARGIN)
                    .flex()
                    .items_center()
                    .gap(UNIT * 3.)
                    .line_height(LINE)
                    .when(file.on_cursor, |row| row.bg(colors.highlight))
                    .text_color(if left_out { colors.muted } else { colors.foreground })
                    .children(check)
                    .child(div().flex_1().min_w_0().truncate().child(look::one_line(&file.path)))
                    .child(div().flex_none().text_color(colors.muted).child(file.counts))
                    .when(file.included.is_some(), |row| {
                        row.cursor_pointer().on_click(cx.listener(move |this, _, window, cx| {
                            this.clicked_file(at, window, cx);
                        }))
                    });
                rows.push(row.into_any_element());
            }
            if let Some(at) = cursor.filter(|_| std::mem::take(&mut self.follow)) {
                self.scroll.scroll_to_item(first + at);
            }
        }
        let said = self.actions.said().map(|said| {
            let (text, color) = match said {
                Said::Step(step) => (look::one_line(step), colors.muted),
                Said::Ended(report) => {
                    let title = look::one_line(&report.title);
                    let text = match &report.description {
                        Some(description) => format!("{title} · {}", look::one_line(description)),
                        None => title,
                    };
                    (text, if report.failed { colors.error } else { colors.success })
                }
            };
            line(text).pt(UNIT * 2.).text_color(color)
        });
        let message = self.actions.reviewing().then(|| {
            div()
                .px(MARGIN)
                .pt(UNIT * 2.)
                .flex()
                .flex_col()
                .gap(UNIT)
                .child(div().text_size(SMALL).text_color(colors.muted).child(git_actions::MESSAGE))
                .child(
                    div()
                        .border(HAIRLINE)
                        .border_color(colors.border)
                        .px(UNIT * 2.)
                        .py(UNIT)
                        .child(Textarea::new(&self.message).appearance(false)),
                )
        });
        let body = div()
            .id("git")
            .max_h(TALL)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .text_size(look::TEXT)
            .children(rows);
        dialog::frame(SharedString::from(look::one_line(&heading)), Some(SharedString::from(state)), cx)
            .track_focus(&self.focus)
            .child(body)
            .children(message)
            .children(said)
            .child(div().h(MARGIN))
    }
}

/// A line of the folder's: its name, what it is, and at its right a warning.
fn pair(name: &'static str, value: String, warning: Option<&'static str>, cx: &App) -> Div {
    let colors = Look::global(cx).colors;
    div()
        .px(MARGIN)
        .flex()
        .gap(UNIT * 4.)
        .line_height(LINE)
        .child(div().w(NAMES).flex_none().text_color(colors.muted).child(name))
        .child(div().flex_1().min_w_0().truncate().child(value))
        .children(warning.map(|warning| div().flex_none().text_color(colors.warning).child(warning)))
}

fn line(text: impl Into<SharedString>) -> Div {
    div().px(MARGIN).line_height(LINE).child(text.into())
}

fn gap() -> AnyElement {
    div().h(UNIT * 3.).into_any_element()
}
