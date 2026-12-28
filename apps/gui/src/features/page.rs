//! The thread's own page: its bar, which is the head of its pane and names the thread and how it stands, what is said
//! on the page under it, and its conversation. With no thread there is a new one, which has said nothing yet. A side
//! chat shows on a page of its own in its pane, made by [`Page::of`].

use crate::conversation::{self, Conversation};
use crate::daemons::Daemons;
use crate::feature::{Ask, Feature, Heard, KeyState, Place, View, Word};
use crate::home::Home;
use crate::keys::{Command, Hint, KeyContext, Owner, PageLayer, entry_of};
use crate::look::{self, HEAD, UNIT};
use crate::parts::Icon;
use crate::preferences;
use crate::shown::Showing;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, InteractiveElement, IntoElement, Keystroke,
    MouseButton, ParentElement, Pixels, Render, StyleRefinement, Styled, Subscription, Window, canvas, div, px,
};
use lithium_client::client::{Notice, Part};
use lithium_client::daemons::{NextMessage, Page as Shown};
use lithium_client::machine::ThreadAt;
use lithium_client::palette::Tone;
use lithium_client::revision::Revision;

mod about;
mod bar;

pub struct Page {
    focus: FocusHandle,
    /// The side chat it shows, in its pane, or else what the window's page shows.
    side_chat: Option<ThreadAt>,
    /// The page's bar, cached as a sibling of the conversation so streaming tokens do not rebuild it on every frame.
    head: Entity<Head>,
    /// What the window's page shows with no thread open, with what it asks passed on as the page's own.
    home: Option<(Entity<Home>, Subscription)>,
    /// Of the page's thread, made as the page turns to it, with what it asks passed on as the page's own.
    conversation: Option<(Entity<Conversation>, Subscription)>,
    /// How many machines the check for updates as the app opened found an update for, which it tells of under its bar.
    updates_found: usize,
    /// The last state of the shown thread observed, so pure open text appends do not redraw the page or its bar.
    seen: Option<SeenThread>,
}

struct SeenThread {
    at: ThreadAt,
    revision: Revision,
    follows: bool,
    rewinding: bool,
    next: NextMessage,
    items: usize,
}

struct Head {
    side_chat: Option<ThreadAt>,
    /// How wide its bar is, as last laid out, for what the bar fits in it.
    wide: Pixels,
}

impl Render for Head {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.side_chat.map_or_else(|| Showing::global(cx).page(), Shown::Thread);
        let measured = cx.entity().downgrade();
        let measure = canvas(
            move |bounds, window, cx| {
                _ = measured.update(cx, |head, cx| {
                    if head.wide != bounds.size.width {
                        head.wide = bounds.size.width;
                        // GPUI does not hear a notice to draw again while it draws, so it is sent once it is done.
                        cx.defer_in(window, |_, _, cx| cx.notify());
                    }
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let side_chat = self.side_chat.is_some();
        div().relative().size_full().child(measure).child(bar::bar(shown, side_chat, self.wide, window, cx))
    }
}

impl Page {
    /// A side chat's, in its pane.
    pub fn of(at: ThreadAt, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::showing(Some(at), None, window, cx)
    }

    fn showing(
        side_chat: Option<ThreadAt>,
        home: Option<(Entity<Home>, Subscription)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let head = cx.new(|_| Head { side_chat, wide: px(0.) });
        let mut page = Self { focus, side_chat, head, home, conversation: None, updates_found: 0, seen: None };
        page.follow(window, cx);
        page
    }

    fn shown(&self, cx: &App) -> Shown {
        self.side_chat.map_or_else(|| Showing::global(cx).page(), Shown::Thread)
    }

    fn sync_seen(&mut self, cx: &App) {
        let at = self.shown(cx).thread();
        self.seen = at.and_then(|at| {
            let of = Daemons::global(cx).snapshot().thread(at)?;
            Some(SeenThread {
                at,
                revision: of.revision(),
                follows: of.follows(),
                rewinding: of.rewinding(),
                next: of.runs_next().clone(),
                items: of.thread().items.len(),
            })
        });
    }

    /// Whether a notice for the shown thread changed anything the page's bar or notices draw, skipping pure open text
    /// appends to replies or thoughts.
    fn thread_changed(&mut self, at: ThreadAt, cx: &App) -> bool {
        let Some(of) = Daemons::global(cx).snapshot().thread(at) else {
            return self.seen.take().is_some();
        };
        let revision = of.revision();
        let follows = of.follows();
        let rewinding = of.rewinding();
        let next = of.runs_next();
        let thread = of.thread();
        let items = thread.items.len();
        let mut skip = false;
        if let Some(prev) = &self.seen
            && prev.at == at
            && prev.follows == follows
            && prev.rewinding == rewinding
            && prev.next == *next
            && prev.items == items
        {
            let since = of.since(prev.revision);
            if conversation::open_text_only(&since, &thread) {
                skip = true;
            }
        }
        self.seen = Some(SeenThread { at, revision, follows, rewinding, next: next.clone(), items });
        !skip
    }

    /// A conversation for the thread the page shows now, where it shows another than before.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.shown(cx).thread();
        if self.conversation.as_ref().map(|(shown, _)| shown.read(cx).at()) == at {
            return;
        }
        self.conversation = at.map(|at| {
            let conversation = cx.new(|cx| Conversation::new(at, window, cx));
            let asks = cx.subscribe(&conversation, |_, _, ask: &Ask, cx| cx.emit(ask.clone()));
            (conversation, asks)
        });
        self.sync_seen(cx);
    }
}

impl EventEmitter<Ask> for Page {}

impl View for Page {
    /// The commands of the page's conversation, which it answers for.
    const OWNERS: &[Owner] = &[Owner::Conversation];

    fn available(&self, command: Command, cx: &App) -> bool {
        self.conversation.as_ref().is_some_and(|(conversation, _)| conversation.read(cx).available(command, cx))
    }

    fn title(&self, command: Command, cx: &App) -> &'static str {
        match &self.conversation {
            Some((conversation, _)) => conversation.read(cx).title(command, cx),
            None => entry_of(command).title,
        }
    }

    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((conversation, _)) = &self.conversation {
            conversation.update(cx, |conversation, cx| conversation.run(command, window, cx));
        }
    }

    /// Of a new thread's page, escape, which reaches it once what is up over the page has closed, asks before its
    /// draft goes, as the terminal's does; not while it starts, as nothing moves the page then.
    fn key_at(&mut self, layer: PageLayer, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some((conversation, _)) = &self.conversation {
            return conversation.update(cx, |conversation, cx| conversation.key_at(layer, keystroke, window, cx));
        }
        let escape = keystroke.key == "escape" && !keystroke.modifiers.modified();
        let new = matches!(self.shown(cx), Shown::New(_)) && !Daemons::global(cx).snapshot().new_thread().starting;
        if layer != PageLayer::Shown || !escape || !new {
            return false;
        }
        cx.emit(Ask::ConfirmDiscardDraft);
        true
    }

    fn key_state(&self, cx: &App) -> KeyState {
        self.conversation.as_ref().map(|(conversation, _)| conversation.read(cx).key_state(cx)).unwrap_or_default()
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        self.conversation.as_ref().map(|(conversation, _)| conversation.read(cx).hints(cx)).unwrap_or_default()
    }

    fn context(&self, context: &mut KeyContext, keyed: bool, cx: &App) {
        if let Some((conversation, _)) = &self.conversation {
            conversation.read(cx).context(context, keyed, cx);
        }
    }

    fn files_named(&self, cx: &App) -> Vec<String> {
        self.conversation.as_ref().map(|(conversation, _)| conversation.read(cx).files_named(cx)).unwrap_or_default()
    }

    /// Its own, or what its conversation has up that takes the keys, as find's line.
    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        let conversation = self.conversation.as_ref().and_then(|(conversation, _)| conversation.read(cx).focus(cx));
        Some(conversation.unwrap_or_else(|| self.focus.clone()))
    }

    /// It draws what the page shows and what is said on it, and the machine it is on.
    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        if let Heard::Shown = heard {
            self.follow(window, cx);
        }
        if let Heard::Word(Word::UpdatesFound(found)) = heard {
            self.updates_found = *found;
            cx.notify();
        }
        if let Some((conversation, _)) = &self.conversation {
            conversation.update(cx, |conversation, cx| conversation.heard(heard, window, cx));
        }
        if let Some((home, _)) = &self.home {
            home.update(cx, |home, cx| home.heard(heard, window, cx));
        }
        let shown = self.shown(cx).thread();
        let moved = matches!(
            heard,
            Heard::Link
                | Heard::Shown
                | Heard::Notice(Notice::Changed(
                    Part::Machines | Part::List | Part::Offers | Part::NewThread | Part::Group
                ))
        );
        let thread_moved = match heard {
            Heard::Notice(Notice::Reopened(at)) if Some(*at) == shown => {
                self.sync_seen(cx);
                true
            }
            Heard::Notice(Notice::Thread(at)) if Some(*at) == shown => self.thread_changed(*at, cx),
            _ => false,
        };
        if moved || thread_moved {
            self.head.update(cx, |_, cx| cx.notify());
            cx.notify();
        } else if preferences::moved(heard) {
            // What is said on the page keeps to the lane the conversation keeps to.
            cx.notify();
        }
    }
}

impl Feature for Page {
    const PLACE: Place = Place::Page;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let home = cx.new(|_| Home::new());
        let asks = cx.subscribe(&home, |_, _, ask: &Ask, cx| cx.emit(ask.clone()));
        Self::showing(None, Some((home, asks)), window, cx)
    }
}

impl Render for Page {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.shown(cx);
        let head =
            div().flex_none().w_full().h(HEAD).child(self.head.clone().cached(StyleRefinement::default().size_full()));
        // What tells of something gone wrong is led by an icon in that tone, so that the tone alone never tells it.
        let about = about::about(self.side_chat, self.updates_found, cx).into_iter().map(|(said, tone)| match tone {
            Tone::Error => conversation::note(said, Some((Icon::Blocked, look::tone(tone, cx))), cx),
            tone => conversation::note(said, None, cx).text_color(look::tone(tone, cx)),
        });
        let said = Showing::global(cx).notes(shown);
        let notes: Vec<_> = about.chain(said.iter().map(|note| conversation::note(note.clone(), None, cx))).collect();
        // What is said on the page stands under its head, in the lane the conversation keeps to.
        let notes = (!notes.is_empty())
            .then(|| look::in_lane(div().flex().flex_col().gap(UNIT).children(notes), cx).flex_none().pt(UNIT * 3.));
        let conversation = match (&self.conversation, &self.home) {
            (Some((conversation, _)), _) => Some(gpui::AnyView::from(conversation.clone())),
            (None, home) => home.as_ref().map(|(home, _)| gpui::AnyView::from(home.clone())),
        };
        let conversation = conversation.map(|conversation| conversation.cached(StyleRefinement::default().size_full()));
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|page, _, window, cx| {
                    if let Some(focus) = page.focus(cx) {
                        window.focus(&focus, cx);
                    }
                }),
            )
            .child(head)
            .children(notes)
            .child(div().flex_1().min_h_0().pt(UNIT * 3.).children(conversation))
    }
}
