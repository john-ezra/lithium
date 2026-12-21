//! The changes pane: the page's thread's changes since it started, or a turn's, and the comments the user writes on
//! their lines for the thread's next message, as the terminal interface's changes pane shows them. What it shows, what
//! its keys do and every word it says are the client library's [`ChangesState`]; this draws it, scrolls it and sends
//! what it asks.
//!
//! Under the shell's bar it says what the changes are of and how many files, then any note that they are not all
//! shown, the files, a hairline, and the chosen file's change, which wraps a long line rather than cutting it. While a
//! comment is written its field shows at the foot.

mod rows;

use crate::daemons::{Daemons, Link};
use crate::feature::{Ask, Heard, KeyState, View};
use crate::keys::{self, Command, Hint, entry_of};
use crate::look::{HAIRLINE, LINE, Look, MARGIN, SMALL, TEXT, UNIT, note};
use crate::shown::Showing;
use gpui::{
    App, AppContext, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, InteractiveElement,
    IntoElement, Keystroke, ListAlignment, ListOffset, ListState, MouseButton, ParentElement, Pixels, Render,
    ScrollStrategy, SharedString, Styled, Subscription, UniformListScrollHandle, Window, canvas, div, font, list,
    prelude::FluentBuilder, px, uniform_list,
};
use gpui_component::input::{Textarea, TextareaState};
use lithium_client::changes::{self, ChangesRequest, ChangesState, Mutation, Mutations, Room};
use lithium_client::client::{Notice, Outcome, Part, Ticket};
use lithium_client::comments;
use lithium_client::diff::{SIDE_BY_SIDE_LEAST, Scrolled, Tone};
use lithium_client::keys::{PaneKeys, Reach};
use lithium_client::link::DROPPED;
use lithium_client::machine::ThreadAt;
use lithium_client::response::Response;
use lithium_client::response::git::GitResponse;
use lithium_client::unsent::DraftOf;
use rows::{Laid, OnPress};

/// Lines of the comment's field, as the terminal's three inside its border.
const WRITING_LINES: usize = 3;

struct Asked {
    ticket: Ticket,
    /// What shows stays until the answer takes its place.
    quietly: bool,
}

pub struct Changes {
    state: ChangesState,
    focus: FocusHandle,
    /// The latest read.
    asked: Option<Asked>,
    comment: Entity<TextareaState>,
    files: UniformListScrollHandle,
    change: ListState,
    laid: Option<Laid>,
    /// The room under the shell's bar, and how wide a column of the monospace face is, as the pane last drew.
    room: Bounds<Pixels>,
    column: Pixels,
    /// Whether the chosen file's change ran past its room as the pane last drew.
    scrolls: bool,
    /// The change was read again, so it is laid out again even where it shows the same file the same way.
    reread: bool,
    /// The file last laid out and where it was scrolled to, kept while a read shows no file.
    kept: Option<(String, ListOffset)>,
    _given: Subscription,
}

impl EventEmitter<Ask> for Changes {}

/// The page's thread, whose changes show.
fn shown(cx: &App) -> Option<ThreadAt> {
    Showing::global(cx).page().thread()
}

/// Whether the daemon of the page's thread can be reached, and what is said of it where it cannot, as a bar says it.
fn down(cx: &App) -> Option<String> {
    let daemons = Daemons::global(cx);
    let word = daemons.down_word(Showing::global(cx).machine()).map(|(word, _)| word);
    // With no link at all nothing can be read, whatever was last heard of the machine.
    let word = word.or_else(|| matches!(daemons.link(), Link::Down(_)).then_some("disconnected"));
    word.map(str::to_owned)
}

fn mutations(at: ThreadAt, cx: &App) -> Option<Mutations> {
    let snapshot = Daemons::global(cx).snapshot();
    Mutation::under(at, |at| snapshot.thread(at).map(|of| of.thread()), snapshot.delegated(at))
}

impl Changes {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let comment = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder("Add a comment…").auto_grow(WRITING_LINES, WRITING_LINES)
        });
        let focus = cx.focus_handle();
        // While a comment is written, the pane given the keys gives them on to its field.
        let given = cx.on_focus(&focus, window, |changes: &mut Self, window, cx| {
            if changes.state.writes() {
                window.focus(&changes.comment.focus_handle(cx), cx);
            }
        });
        let mut changes = Self {
            state: ChangesState::default(),
            focus,
            asked: None,
            comment,
            files: UniformListScrollHandle::new(),
            change: ListState::new(0, ListAlignment::Top, px(600.)),
            laid: None,
            room: Bounds::default(),
            column: px(8.),
            scrolls: false,
            reread: false,
            kept: None,
            _given: given,
        };
        // It reads as it opens, as the terminal's does.
        if let Some(thread) = shown(cx) {
            changes.read(thread, false, window, cx);
        }
        changes
    }

    fn wide(&self) -> bool {
        self.room.size.width >= self.column * f32::from(SIDE_BY_SIDE_LEAST)
    }

    /// `quietly` for the changes of the thread shown since it started, read again as they show.
    fn read(&mut self, thread: ThreadAt, quietly: bool, window: &mut Window, cx: &mut Context<Self>) {
        let snapshot = Daemons::global(cx).snapshot();
        let turns = snapshot.thread(thread).map(|of| changes::ended_turns(&of.thread())).unwrap_or_default();
        if !quietly {
            self.close_writing(window, cx);
            if self.state.thread() != Some(thread) {
                self.kept = None;
                self.scroll_to_first();
            }
        }
        let turn = self.state.reading(thread, turns, mutations(thread, cx), quietly);
        self.reread = true;
        // The daemon answers only the latest, so an earlier read is no longer waited on.
        self.asked = match Daemons::global(cx).client() {
            Some(client) => Some(Asked { ticket: client.diff_thread(thread, turn), quietly }),
            None => {
                self.state.unanswered(quietly, DROPPED);
                None
            }
        };
        cx.notify();
    }

    /// As the client library's [`ChangesState::stale`] says, once nothing is waited on. Each read waits for the last,
    /// so that through a run of edits each is answered and none overtaken by the next.
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.state.thread().filter(|thread| shown(cx) == Some(*thread) && down(cx).is_none()) else {
            return;
        };
        if self.asked.is_none() && self.state.stale(&mutations(thread, cx)) {
            self.read(thread, true, window, cx);
        }
    }

    /// Only the latest read's answer is taken.
    fn answered(&mut self, ticket: Ticket, outcome: &Outcome, window: &mut Window, cx: &mut Context<Self>) {
        let Some(asked) = self.asked.take_if(|asked| asked.ticket == ticket) else { return };
        match outcome {
            Outcome::Response(Response::Git(GitResponse::Diff(said))) => {
                self.state.answered(asked.quietly, said.as_ref().map_err(String::as_str), rows::one_line);
            }
            // What shows stays, and is read again once the link is back.
            Outcome::Dropped | Outcome::NotSent(_) => self.state.unanswered(asked.quietly, DROPPED),
            _ => {
                self.asked = Some(asked);
                return;
            }
        }
        self.reread = true;
        self.reveal_file();
        cx.notify();
        self.refresh(window, cx);
    }

    fn close_writing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.comment.update(cx, |field, cx| field.set_value("", window, cx));
        if self.comment.focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        }
    }

    fn scroll_to_first(&mut self) {
        self.change.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.) });
        self.files.scroll_to_item(0, ScrollStrategy::Top);
    }

    /// The chosen file's change laid out, again only where what it shows has changed. The same file read again stays
    /// where it was scrolled to, as the terminal's does, even through a read that showed no file while it was waited on.
    fn lay_out(&mut self, cx: &App) {
        let diff = &self.state.diff;
        let Some(file) = diff.chosen_file() else {
            if let Some(before) = self.laid.take() {
                self.kept = Some((before.path, self.change.logical_scroll_top()));
            }
            if self.change.item_count() > 0 {
                self.change.reset(0);
            }
            return;
        };
        let (side_by_side, comments) = (diff.shows_side_by_side(self.wide()), diff.chosen_comments());
        let fresh = self.laid.as_ref().is_some_and(|laid| laid.fresh(diff.chosen(), side_by_side, &comments, cx));
        if fresh && !self.reread {
            return;
        }
        self.reread = false;
        let laid = Laid::of(file, diff.chosen(), side_by_side, comments, cx);
        let before = self.laid.take().map(|before| (before.path, self.change.logical_scroll_top()));
        let kept = before.or_else(|| self.kept.take());
        self.change.reset(laid.rows.len());
        if let Some((path, top)) = kept
            && path == laid.path
        {
            self.change.scroll_to(top);
        }
        self.laid = Some(laid);
    }

    fn scroll(&mut self, scrolled: Scrolled) {
        let page = self.change.viewport_bounds().size.height.max(LINE);
        let last = self.change.item_count().saturating_sub(1);
        match scrolled {
            Scrolled::Up => self.change.scroll_by(-LINE),
            Scrolled::Down => self.change.scroll_by(LINE),
            Scrolled::PageUp => self.change.scroll_by(-page),
            Scrolled::PageDown => self.change.scroll_by(page),
            Scrolled::Home | Scrolled::ToFirst => {
                self.change.scroll_to(ListOffset { item_ix: 0, offset_in_item: px(0.) });
            }
            Scrolled::End => self.change.scroll_to_reveal_item(last),
            Scrolled::Afresh => self.scroll_to_first(),
        }
    }

    /// What the pane's key needs of where it shows: how many lines a page is, and the line at the top.
    fn key_room(&self) -> Room {
        let page = (self.change.viewport_bounds().size.height / LINE).floor().max(1.) as usize;
        let in_sight = |row: usize| self.change.item_is_below_viewport(row) != Some(true);
        let top =
            self.laid.as_ref().and_then(|laid| laid.line_in_sight(self.change.logical_scroll_top().item_ix, in_sight));
        Room { wide: self.wide(), page, top }
    }

    /// The line marked stays in sight as the mark moves.
    fn reveal_mark(&mut self, cx: &App) {
        self.lay_out(cx);
        let row = self.state.diff.marked_at().and_then(|at| self.laid.as_ref()?.row_of(at));
        if let Some(row) = row {
            self.change.scroll_to_reveal_item(row);
        }
    }

    fn reveal_file(&self) {
        self.files.scroll_to_item(self.state.diff.chosen(), ScrollStrategy::Nearest);
    }

    fn asked(&mut self, asks: ChangesRequest, window: &mut Window, cx: &mut Context<Self>) {
        let page = DraftOf::Thread;
        match asks {
            ChangesRequest::Back => cx.emit(Ask::Close),
            ChangesRequest::Read => {
                if let Some(thread) = shown(cx).filter(|_| down(cx).is_none()) {
                    self.read(thread, false, window, cx);
                }
            }
            ChangesRequest::Write => window.focus(&self.comment.focus_handle(cx), cx),
            ChangesRequest::StopWriting => self.close_writing(window, cx),
            // The thread shown is the one whose changes show.
            ChangesRequest::Comment(comment) => {
                self.close_writing(window, cx);
                if let (Some(thread), Some(client)) = (shown(cx), Daemons::global(cx).client()) {
                    client.add_comment(page(thread), comment);
                }
            }
            ChangesRequest::Uncomment(comment) => {
                if let (Some(thread), Some(client)) = (shown(cx), Daemons::global(cx).client()) {
                    client.remove_comment(page(thread), comment);
                }
            }
        }
    }

    /// Those of the draft's comments on the changes shown show under their lines.
    fn follow_comments(&mut self, cx: &App) {
        let Some(thread) = shown(cx) else { return };
        let draft = Daemons::global(cx).snapshot().draft(DraftOf::Thread(thread));
        self.state.show_comments(&comments::of(&draft.contexts));
    }

    /// While a comment is written the change holds still, so that the comment stays on the lines it is written on.
    fn click_line(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if !self.state.writes() && self.state.diff.point_line(line) {
            cx.notify();
        }
    }

    fn click_file(&mut self, file: usize, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.state.writes() {
            return;
        }
        self.state.diff.point_file(file);
        self.scroll(Scrolled::ToFirst);
        cx.notify();
    }
}

impl View for Changes {
    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(press) = keys::press(keystroke, false) else { return false };
        self.lay_out(cx);
        let text = self.comment.read(cx).value().to_string();
        let pressed = self.state.key(&press, &text, &self.key_room());
        if let Some(scrolled) = pressed.scroll {
            self.scroll(scrolled);
        }
        if self.state.diff.marking() {
            self.reveal_mark(cx);
        }
        self.reveal_file();
        if let Some(asks) = pressed.asks {
            self.asked(asks, window, cx);
        }
        if pressed.took {
            cx.notify();
        }
        pressed.took
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        let pane = PaneKeys { kind: Reach::CHANGES, ending: None, holds_keys: self.state.writes(), running: false };
        KeyState { pane: Some(pane), ..KeyState::default() }
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        let reachable = down(cx).is_none();
        let own = self.state.hints(self.wide(), self.scrolls, reachable);
        let bindings = keys::bindings(cx);
        let hint = |command: Command| bindings.hint(command, entry_of(command).hint, |_| true);
        let others = match self.state.writes() {
            true => vec![hint(Command::NextPane)],
            false => {
                vec![hint(Command::Threads), hint(Command::Terminal).filter(|_| reachable), hint(Command::NextPane)]
            }
        };
        own.into_iter().chain(others.into_iter().flatten()).collect()
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) => self.answered(*ticket, outcome, window, cx),
            Heard::Notice(Notice::Thread(_) | Notice::Reconnected(_) | Notice::Changed(Part::Machines))
            | Heard::Link => {
                self.refresh(window, cx);
                cx.notify();
            }
            Heard::Notice(Notice::Changed(Part::Drafts)) => cx.notify(),
            _ => {}
        }
    }
}

impl Render for Changes {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.follow_comments(cx);
        self.lay_out(cx);
        let look = Look::global(cx);
        let (colors, sans, mono) = (look.colors, look.sans.clone(), look.mono.clone());
        let column = window
            .text_system()
            .advance(window.text_system().resolve_font(&font(mono.clone())), TEXT, 'm')
            .map_or(self.column, |size| size.width);
        let this = cx.entity();
        // Where it is laid out, which says whether two sides fit and how many files are listed, and whether the change
        // runs past its room, which the keys line names. Both are known only as it paints, when the change's list has
        // been laid out, and GPUI does not hear a notice to draw again while it draws, so it is sent once it is done.
        let measure = canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                this.update(cx, |changes, cx| {
                    let scrolls = changes.laid.is_some() && changes.change.max_offset_for_scrollbar().y > px(0.);
                    let measured = (bounds, column, scrolls);
                    if (changes.room, changes.column, changes.scrolls) != measured {
                        (changes.room, changes.column, changes.scrolls) = measured;
                        cx.defer_in(window, |_, _, cx| cx.notify());
                    }
                })
            },
        )
        .absolute()
        .size_full();
        let status = down(cx).unwrap_or_else(|| self.state.diff.status());
        // What is said is read as prose, in the face the rest of the app is read in; paths and code are monospace.
        let bar = div()
            .font_family(sans.clone())
            .h(LINE + UNIT * 2.)
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap(UNIT * 4.)
            .px(UNIT * 2.)
            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(self.state.title()))
            .child(div().flex_none().text_color(colors.muted).child(status));
        let wide = self.wide();
        let notes: Vec<String> = self.state.diff.partial().into_iter().chain(self.state.diff.narrow(wide)).collect();
        let notes = (!notes.is_empty()).then(|| {
            let notes = notes.into_iter().map(|said| div().child(said));
            div()
                .flex_none()
                .px(UNIT * 2.)
                .pb(UNIT)
                .font_family(sans.clone())
                .text_color(colors.warning)
                .children(notes)
        });
        let body = match self.state.diff.instead() {
            Some((said, tone)) => {
                let color = match tone {
                    Tone::Quiet => colors.muted,
                    Tone::Fault => colors.error,
                };
                div().px(UNIT * 2.).font_family(sans).text_color(color).child(said).into_any_element()
            }
            None => self.files_and_change(window, cx).into_any_element(),
        };
        div()
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .font_family(mono)
            .text_size(TEXT)
            .line_height(LINE)
            .text_color(colors.foreground)
            .child(measure)
            .on_mouse_down(MouseButton::Left, cx.listener(|changes, _, window, cx| window.focus(&changes.focus, cx)))
            .child(bar)
            .children(notes)
            .child(div().flex_1().min_h_0().flex().flex_col().child(body))
            .when(self.state.writes(), |pane| pane.child(self.writing(cx)))
    }
}

impl Changes {
    /// The files, a third of the room at most, a hairline, and the chosen file's change.
    fn files_and_change(&self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let files = self.state.diff.files_read();
        let most = ((self.room.size.height / LINE / 3.).floor() as usize).max(1);
        let listed = uniform_list(
            "changed files",
            files,
            cx.processor(|changes: &mut Self, shown: std::ops::Range<usize>, _window, cx| {
                let chosen = changes.state.diff.chosen();
                shown
                    .filter_map(|at| {
                        let file = changes.state.diff.files().get(at)?;
                        let row = rows::file_row(file, at == chosen, cx).id(("file", at)).cursor_pointer();
                        Some(row.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |changes, _, window, cx| changes.click_file(at, window, cx)),
                        ))
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.files)
        .h(LINE * files.min(most) as f32)
        .flex_none();
        let marked = self.state.diff.marked();
        let row = cx.processor(move |changes: &mut Self, at: usize, _window, cx| {
            let Some(laid) = changes.laid.as_ref() else { return div().into_any_element() };
            let entity = cx.entity();
            let click = |line: usize| -> OnPress {
                let entity = entity.clone();
                Box::new(move |_, window, cx| entity.update(cx, |changes, cx| changes.click_line(line, window, cx)))
            };
            laid.draw(at, marked.as_ref(), &click, cx)
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(listed)
            .child(div().flex_none().h(HAIRLINE).bg(colors.border))
            .child(list(self.change.clone(), move |at, window, cx| row(at, window, cx)).flex_1().min_h_0())
    }

    /// The comment's field, titled with the lines it is on.
    fn writing(&self, cx: &App) -> impl IntoElement {
        let look = Look::global(cx);
        let on: SharedString = format!("Comment on {}", self.state.writing_on()).into();
        div()
            .font_family(look.sans.clone())
            .flex_none()
            .m(UNIT * 2.)
            .p(UNIT * 2.)
            .border_1()
            .border_color(look.colors.border)
            .flex()
            .flex_col()
            .gap(UNIT)
            .child(note(on, cx).text_size(SMALL).truncate())
            .child(Textarea::new(&self.comment).appearance(false))
            .pb(MARGIN / 2.)
    }
}
