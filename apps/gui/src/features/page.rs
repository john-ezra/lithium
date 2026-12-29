//! The thread's own page: its bar, which is the head of its pane and names the thread and how it stands, what is said
//! on the page under it, and its conversation. With no thread there is a new one, which has said nothing yet. A side
//! chat shows on a page of its own in its pane, made by [`Page::of`].

use crate::conversation::{self, Conversation};
use crate::daemons::Daemons;
use crate::feature::{Ask, Feature, Heard, KeyState, Place, View, Word};
use crate::home::{self, Home};
use crate::keys::{Command, Hint, KeyContext, Owner, PageLayer, entry_of};
use crate::look::{self, UNIT};
use crate::parts::{self, Icon};
use crate::preferences;
use crate::shown::Showing;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, InteractiveElement, IntoElement, Keystroke,
    MouseButton, ParentElement, Pixels, Render, StyleRefinement, Styled, Subscription, Window, canvas, div, px,
};
use lithium_client::client::{Notice, Part};
use lithium_client::daemons::Page as Shown;
use lithium_client::machine::ThreadAt;
use lithium_client::palette::Tone;
use lithium_client::settings::{UPDATE_ACTIONS, update_notice};

mod about;
mod bar;

pub struct Page {
    focus: FocusHandle,
    /// The side chat it shows, in its pane, or else what the window's page shows.
    side_chat: Option<ThreadAt>,
    /// What the window's page shows with no thread open, with what it asks passed on as the page's own.
    home: Option<(Entity<Home>, Subscription)>,
    /// Of the page's thread, made as the page turns to it, with what it asks passed on as the page's own.
    conversation: Option<(Entity<Conversation>, Subscription)>,
    /// How many machines the check for updates as the app opened found an update for, which it tells of under its bar.
    updates_found: usize,
    /// How wide its bar is, as last laid out, for what the bar fits in it.
    wide: Pixels,
    room_for_prompt: bool,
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
        let mut page =
            Self { focus, side_chat, home, conversation: None, updates_found: 0, wide: px(0.), room_for_prompt: true };
        page.follow(window, cx);
        page
    }

    fn shown(&self, cx: &App) -> Shown {
        self.side_chat.map_or_else(|| Showing::global(cx).page(), Shown::Thread)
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
        // What is said on the page keeps to the lane the conversation keeps to.
        if moved || preferences::moved(heard) {
            cx.notify();
        }
        if let Heard::Notice(Notice::Thread(at) | Notice::Reopened(at)) = heard
            && Some(*at) == shown
        {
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.shown(cx);
        let measured = cx.entity().downgrade();
        let measure = canvas(
            move |bounds, window, cx| {
                _ = measured.update(cx, |page, cx| {
                    // A tray of attachments or a notice can leave too little room for the greeting.
                    let fits = page.conversation.is_some() || bounds.size.height >= home::prompt_height();
                    if page.wide != bounds.size.width || page.room_for_prompt != fits {
                        page.wide = bounds.size.width;
                        page.room_for_prompt = fits;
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
        let head = bar::bar(shown, side_chat, self.wide, window, cx);
        let updates = (!side_chat && self.updates_found > 0).then(|| {
            let buttons = parts::buttons(
                UPDATE_ACTIONS.map(|(name, _)| name),
                None,
                |_, at, _, cx| cx.emit(Ask::Run(UPDATE_ACTIONS[at].1)),
                cx,
            )
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            });
            conversation::note(update_notice(self.updates_found), None, cx)
                .items_center()
                .text_color(look::tone(Tone::Accent, cx))
                .child(buttons)
        });
        // What tells of something gone wrong is led by an icon in that tone, so that the tone alone never tells it.
        let about = about::about(self.side_chat, cx).into_iter().map(|(said, tone)| match tone {
            Tone::Error => conversation::note(said, Some((Icon::Blocked, look::tone(tone, cx))), cx),
            tone => conversation::note(said, None, cx).text_color(look::tone(tone, cx)),
        });
        let said = Showing::global(cx).notes(shown);
        let notes: Vec<_> =
            about.chain(updates).chain(said.iter().map(|note| conversation::note(note.clone(), None, cx))).collect();
        // What is said on the page stands under its head, in the lane the conversation keeps to.
        let notes = (!notes.is_empty())
            .then(|| look::in_lane(div().flex().flex_col().gap(UNIT).children(notes), cx).flex_none().pt(UNIT * 3.));
        let conversation = match (&self.conversation, &self.home) {
            (Some((conversation, _)), _) => Some(gpui::AnyView::from(conversation.clone())),
            (None, Some((home, _))) if self.room_for_prompt => Some(gpui::AnyView::from(home.clone())),
            _ => None,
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
            .child(div().relative().flex_1().min_h_0().pt(UNIT * 3.).child(measure).children(conversation))
    }
}
