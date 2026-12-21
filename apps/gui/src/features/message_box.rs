//! The message box, which takes what is typed to the agent, and the line under it, which names what the next message
//! runs on beside the button that sends it or stops the turn. What the box holds is the client library's draft of what
//! the page shows: each edit goes to the library, and the box shows what the library holds as the page changes or the
//! library changes it, so that a draft outlives a page left and a dropped link, and is the one the terminal interface
//! shows. What Enter and the box's commands do as the page stands is the library's, in
//! [`lithium_client::message_box`]. Its text input is `gpui-component`'s, drawn in Lithium's palette; the block around
//! it, with the line down its left that shows it has the keys, is Lithium's own.

use crate::daemons::Daemons;
use crate::feature::{Ask, Feature, Heard, Opening, Place, View, Word};
use crate::keys::{self, Command, DialogKind, Hint, KeyContext, Owner};
use crate::look::{LANE, LINE, Look, MARGIN, SMALL, UNIT};
use crate::shown::Showing;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla, InteractiveElement, IntoElement,
    Keystroke, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use lithium_client::client::{Notice, Part};
use lithium_client::daemons::Page;
use lithium_client::message_box::{self, PLACEHOLDER, Primary, RunSettings, SendMode, Sending, Stands};
use lithium_client::unsent::{Draft, DraftOf, EditEnd};

/// The block's line, as wide as the terminal's heavy bar.
const BAR: f32 = 3.;

/// A send that cannot go yet is the button faded into the box, at the opacity T3 Code gives it.
const IDLE: f32 = 0.64;

pub struct MessageBox {
    input: Entity<TextareaState>,
    /// Whose draft the box holds: the page's.
    of: DraftOf,
    /// As the library last held it, which the box draws from beside its text.
    draft: Draft,
    /// What the box told the library it holds that the library has yet to show it holds, oldest first. While any is
    /// left, what the library shows is behind what was typed, and the box keeps what it holds.
    typed: Vec<String>,
    /// What the line under the box names the next message as running on.
    runs: Option<RunSettings>,
    _typing: Subscription,
}

impl EventEmitter<Ask> for MessageBox {}

impl MessageBox {
    /// How the page stands for the box, as the library reads it.
    fn stands(&self, cx: &App) -> Stands {
        let (daemons, page) = (Daemons::global(cx), Showing::global(cx).page());
        let snapshot = daemons.snapshot();
        let of = page.thread().and_then(|at| snapshot.thread(at));
        let thread = of.as_ref().map(|of| of.thread());
        let new = snapshot.new_thread();
        let new_thread = matches!(page, Page::New(_));
        let machine = Showing::global(cx).machine();
        let followed = new_thread || of.as_ref().is_some_and(|of| of.follows());
        Stands {
            reachable: daemons.client().is_some() && snapshot.up(machine) && followed,
            starting: new.starting,
            unplaced: new_thread && new.choices.folder.is_empty(),
            rewinding: of.as_ref().is_some_and(|of| of.rewinding()),
            ..Stands::of(new_thread, thread.as_deref(), &self.draft, &self.input.read(cx).value())
        }
    }

    /// The command the button runs while nothing is typed: Stop, while the page's thread can be stopped.
    fn halts(&self, stands: &Stands, cx: &App) -> Option<Command> {
        let at = Showing::global(cx).page().thread()?;
        let thread = Daemons::global(cx).snapshot().thread(at)?.thread();
        message_box::stopping(&thread, stands.reachable, stands.editing).map(|_| Command::Stop)
    }

    /// What the box holds goes as `how` says, to the page's thread or as the first message of its new thread.
    fn send(&mut self, how: SendMode, window: &mut Window, cx: &mut Context<Self>) {
        let sending = self.stands(cx).sending(how);
        let (page, daemons) = (Showing::global(cx).page(), Daemons::global(cx));
        let Some(client) = daemons.client() else { return };
        match (sending, page) {
            (Sending::Nothing, _) => {}
            (Sending::Start { then_new }, Page::New(machine)) => {
                let folder = daemons.snapshot().new_thread().choices.folder;
                let alone = daemons.snapshot().offer(machine).and_then(|offer| offer.scratch) == Some(folder);
                cx.emit(Ask::Start { alone, then_new });
            }
            (Sending::Resume, Page::Thread(at)) => _ = client.resume_thread(at),
            (Sending::Save, Page::Thread(at)) => {
                client.end_edit(at, EditEnd::Saved);
                self.replaced(cx);
            }
            (Sending::Send { steer, then_new }, Page::Thread(at)) => {
                client.send_draft(at, steer);
                self.clear(window, cx);
                cx.emit(Ask::Say(Word::Typed));
                cx.emit(Ask::ClearNotes);
                if then_new {
                    cx.emit(Ask::NewHere);
                }
            }
            _ => {}
        }
    }

    /// The box empties at once, as the library empties the draft it sent, and holds nothing older the library shows
    /// before it shows that.
    fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.typed = vec![String::new()];
        self.input.update(cx, |input, cx| input.set_value("", window, cx));
    }

    /// The edit of a waiting message ends as `how` says, and the box holds again what it held before.
    fn end_edit(&mut self, how: EditEnd, cx: &mut Context<Self>) {
        if let (Page::Thread(at), Some(client)) = (Showing::global(cx).page(), Daemons::global(cx).client()) {
            client.end_edit(at, how);
            self.replaced(cx);
        }
    }

    /// The library is to replace what the box holds, once it has taken all that was typed before: the box shows what
    /// it holds next, whatever was typed.
    fn replaced(&mut self, cx: &mut Context<Self>) {
        self.typed.clear();
        cx.emit(Ask::Say(Word::Typed));
    }

    /// The box holds what the library holds for the page, and what the line under it says follows.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = Showing::global(cx).page();
        let of = match page {
            Page::Thread(at) => DraftOf::Thread(at),
            Page::New(_) => DraftOf::New,
        };
        if of != self.of {
            self.of = of;
            self.typed.clear();
        }
        let snapshot = Daemons::global(cx).snapshot();
        self.draft = snapshot.draft(of);
        self.runs = runs_on(page, cx);
        let held = self.draft.shown();
        if let Some(at) = self.typed.iter().position(|typed| *typed == held) {
            self.typed.drain(..=at);
        } else if self.typed.is_empty() && self.input.read(cx).value() != held {
            self.input.update(cx, |input, cx| {
                input.set_value(held.clone(), window, cx);
                input.set_selected_range(held.len()..held.len(), cx);
            });
        }
        cx.notify();
    }

    /// Each edit of the box goes to the library as the page's draft.
    fn typed(&mut self, cx: &mut Context<Self>) {
        let Some(client) = Daemons::global(cx).client() else { return };
        let text = self.input.read(cx).value().to_string();
        self.typed.push(text.clone());
        client.type_into(self.of, text);
        cx.notify();
    }

    /// The model, its options and the mode, each running the command that chooses it, and the button.
    fn line(&self, stands: &Stands, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let mut named = div().flex().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().gap(UNIT);
        if let Some(runs) = &self.runs {
            let options = runs.options.join(" · ");
            let mode = if stands.new_thread { "" } else { runs.mode.as_str() };
            let parts = [
                (runs.model.as_str(), colors.foreground, Command::Model),
                (options.as_str(), colors.muted, Command::Effort),
                (mode, colors.muted, Command::Mode),
            ];
            let mut first = true;
            for (at, (part, color, command)) in parts.into_iter().enumerate() {
                if part.is_empty() {
                    continue;
                }
                if !first {
                    named = named.child(div().text_color(colors.muted).child("·"));
                }
                first = false;
                named = named.child(chooser(("runs-on", at), part.to_owned(), color, command, cx));
            }
        }
        let primary = stands.primary(self.halts(stands, cx));
        // From where the text area sets its text, so that the line starts under the text.
        let inset = gpui_component::Size::Medium.input_px();
        div()
            .flex()
            .items_center()
            .gap(UNIT * 2.)
            .pl(inset)
            .text_size(SMALL)
            .child(named)
            .child(self.button(primary, cx))
    }

    /// Sends, steers, resumes or saves, or stops the turn while nothing is typed; faded while sending cannot go.
    fn button(&self, primary: Primary, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let fill = if matches!(primary, Primary::Halt(_)) { colors.error } else { colors.accent };
        let button = div()
            .id("send")
            .flex_none()
            .px(UNIT * 2.)
            .h(LINE)
            .flex()
            .items_center()
            .bg(fill)
            .text_color(colors.background)
            .child(primary.word());
        match primary {
            Primary::Idle => button.opacity(IDLE),
            Primary::Halt(command) => {
                button.cursor_pointer().on_click(cx.listener(move |_, _, _, cx| cx.emit(Ask::Run(command))))
            }
            _ => button
                .cursor_pointer()
                .on_click(cx.listener(|this, _, window, cx| this.send(SendMode::Steering, window, cx))),
        }
    }
}

/// A part of the line under the box, which a click on opens the chooser of what it names, as its key would.
fn chooser(
    id: (&'static str, usize),
    text: String,
    color: Hsla,
    command: Command,
    cx: &mut Context<MessageBox>,
) -> impl IntoElement {
    div()
        .id(id)
        .flex_none()
        .text_color(color)
        .cursor_pointer()
        .child(SharedString::from(text))
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(Ask::Run(command))))
}

/// What the page's next message runs on, as the library holds it.
fn runs_on(page: Page, cx: &App) -> Option<RunSettings> {
    let snapshot = Daemons::global(cx).snapshot();
    let machine = Showing::global(cx).machine();
    let (thread, agent, selection) = match page {
        Page::Thread(at) => {
            let of = snapshot.thread(at)?;
            (Some(of.thread()), of.agent(), of.selection())
        }
        Page::New(_) => {
            let new = snapshot.new_thread();
            (None, new.agent, new.selection)
        }
    };
    let listed = agent.clone().and_then(|agent| snapshot.models(machine, agent));
    RunSettings::of(thread.as_deref(), agent.as_deref(), selection, listed.as_ref())
}

impl View for MessageBox {
    const OWNERS: &[Owner] = &[Owner::MessageBox];

    fn available(&self, command: Command, cx: &App) -> bool {
        match command {
            Command::Usage => true,
            command => self.stands(cx).available(command),
        }
    }

    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let at = Showing::global(cx).page().thread();
        match command {
            Command::Queue => self.send(SendMode::Queued, window, cx),
            Command::SendAndNew | Command::SendInBackground => self.send(SendMode::ThenNew, window, cx),
            Command::SendNow | Command::EditQueued => {
                let (Some(at), Some(client)) = (at, Daemons::global(cx).client()) else { return };
                match command {
                    Command::SendNow => client.send_now(at),
                    _ => client.edit_next(at),
                }
                self.replaced(cx);
            }
            Command::NewLocal => cx.emit(Ask::NewHere),
            Command::Usage => cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Usage))),
            _ => {}
        }
    }

    /// Enter sends, or saves the edit of a waiting message, which Escape cancels and Ctrl+X removes. Shift+Enter is left
    /// to the box, which breaks the line.
    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let held = &keystroke.modifiers;
        let plain = !(held.shift || held.alt || held.control || held.platform);
        let editing = self.draft.edit.is_some() && self.stands(cx).reachable;
        match keystroke.key.as_str() {
            "enter" if plain => self.send(SendMode::Steering, window, cx),
            "escape" if plain && editing => self.end_edit(EditEnd::Cancelled, cx),
            "x" if editing && held.control && !(held.shift || held.alt || held.platform) => {
                self.end_edit(EditEnd::Removed, cx);
            }
            _ => return false,
        }
        true
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        let stands = self.stands(cx);
        let queue = |command| command == Command::Queue && stands.available(command);
        let mut hints: Vec<Hint> = stands.enter().map(|enter| Hint::own("enter", enter)).into_iter().collect();
        if stands.steers() {
            hints.extend(keys::bindings(cx).hint(Command::Queue, "queue", queue));
        }
        if stands.saves() {
            hints.push(Hint::own("enter", "save"));
        }
        if stands.reachable && stands.editing {
            hints.extend([Hint::own("esc", "cancel"), Hint::own("ctrl+x", "remove")]);
        }
        hints.push(Hint::own("shift+enter", "new line"));
        hints
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        Some(self.input.focus_handle(cx))
    }

    fn context(&self, context: &mut KeyContext, keyed: bool, cx: &App) {
        context.composer = keyed;
        context.empty = keyed && self.draft.is_empty() && self.input.read(cx).value().is_empty();
        if let Some(at) = Showing::global(cx).page().thread() {
            let thread = Daemons::global(cx).snapshot().thread(at);
            context.turn = thread.is_some_and(|of| of.thread().running_turn.is_some());
        }
    }

    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        let page = Showing::global(cx).page();
        let follows = match heard {
            Heard::Shown | Heard::Link => true,
            Heard::Notice(Notice::Thread(at)) => page.thread() == Some(*at),
            Heard::Notice(Notice::Changed(part)) => {
                matches!(part, Part::Drafts | Part::Machines | Part::Models | Part::NewThread | Part::Offers)
            }
            Heard::Notice(
                Notice::Dropped { .. } | Notice::Reconnected(_) | Notice::NotStarted { .. } | Notice::NotChanged { .. },
            ) => true,
            _ => false,
        };
        if follows {
            self.follow(window, cx);
        }
    }
}

impl Feature for MessageBox {
    const PLACE: Place = Place::MessageBox;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextareaState::new(window, cx).placeholder(PLACEHOLDER).auto_grow(2, 12));
        let typing = cx.subscribe_in(&input, window, |this: &mut Self, _, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event {
                this.typed(cx);
            }
        });
        Self { input, of: DraftOf::New, draft: Draft::default(), typed: Vec::new(), runs: None, _typing: typing }
    }
}

impl Render for MessageBox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let keyed = self.input.focus_handle(cx).is_focused(window);
        let stands = self.stands(cx);
        let block = div()
            .w_full()
            .max_w(LANE)
            .flex()
            .flex_col()
            .gap(UNIT * 2.)
            .bg(colors.raised)
            .border_l(px(BAR))
            .border_color(if keyed { colors.accent } else { colors.border })
            .pl(MARGIN - px(BAR))
            .pr(MARGIN)
            .py(UNIT * 3.)
            .child(Textarea::new(&self.input).appearance(false))
            .child(self.line(&stands, cx));
        div().w_full().flex().justify_center().px(MARGIN * 2.).pb(MARGIN / 2.).child(block)
    }
}
