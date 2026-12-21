//! The thread's own page: its bar, which names the thread and how it stands, what is said on the page under it, and
//! its conversation. With no thread there is a new one, which has said nothing yet.

use crate::conversation::Conversation;
use crate::daemons::Daemons;
use crate::feature::{Ask, Feature, Heard, KeyState, Place, View, Word};
use crate::home::Home;
use crate::keys::{Command, Hint, KeyContext, Owner, PageLayer, entry_of};
use crate::look::{self, Look, MARGIN, UNIT};
use crate::preferences;
use crate::shown::Showing;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, InteractiveElement, IntoElement, Keystroke,
    MouseButton, ParentElement, Render, StyleRefinement, Styled, Subscription, Window, div,
};
use lithium_client::client::{Notice, Part};
use lithium_client::daemons::Page as Shows;

mod about;

pub struct Page {
    focus: FocusHandle,
    /// What the page shows with no thread open, with what it asks passed on as the page's own.
    home: (Entity<Home>, Subscription),
    /// Of the page's thread, made as the page turns to it, with what it asks passed on as the page's own.
    conversation: Option<(Entity<Conversation>, Subscription)>,
    /// How many machines the check for updates as the app opened found an update for, which it tells of under its bar.
    updates_found: usize,
}

impl Page {
    /// A conversation for the thread the page shows now, where it shows another than before.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let at = Showing::global(cx).page().thread();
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

    fn key_at(&mut self, layer: PageLayer, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((conversation, _)) = &self.conversation else { return false };
        conversation.update(cx, |conversation, cx| conversation.key_at(layer, keystroke, window, cx))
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

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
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
        self.home.0.update(cx, |home, cx| home.heard(heard, window, cx));
        let moved = matches!(
            heard,
            Heard::Link
                | Heard::Shown
                | Heard::Notice(Notice::Changed(Part::Machines | Part::List | Part::Offers | Part::NewThread))
        );
        // Its head keeps to the lane the conversation keeps to.
        if moved || preferences::moved(heard) {
            cx.notify();
        }
    }
}

impl Feature for Page {
    const PLACE: Place = Place::Page;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let home = cx.new(|_| Home::new());
        let asks = cx.subscribe(&home, |_, _, ask: &Ask, cx| cx.emit(ask.clone()));
        let mut page = Self { focus: cx.focus_handle(), home: (home, asks), conversation: None, updates_found: 0 };
        page.follow(window, cx);
        page
    }
}

impl Render for Page {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (daemons, showing) = (Daemons::global(cx), Showing::global(cx));
        let machine = showing.machine();
        let down = daemons.down_word(machine);
        let stands = match down {
            Some((word, _)) => word.to_owned(),
            None if daemons.client().is_none() => "linking".to_owned(),
            None => {
                let machine = showing.machine();
                let machines = daemons.snapshot().machines();
                machines.into_iter().find(|state| state.machine == machine).map(|state| state.name).unwrap_or_default()
            }
        };
        let title = match showing.page() {
            Shows::New(_) => "New thread".to_owned(),
            Shows::Thread(at) => {
                daemons.snapshot().thread(at).map_or_else(String::new, |of| of.thread().title().into_owned())
            }
        };
        let bar = div().flex().flex_row().justify_between().child(look::heading(title)).child(
            look::note(stands, cx).when(down.is_some(), |stands| stands.text_color(Look::global(cx).colors.warning)),
        );
        let about = about::about(self.updates_found, cx)
            .into_iter()
            .map(|(said, tone)| look::note(said, cx).text_color(look::tone(tone, cx)));
        let notes = about.chain(showing.notes().iter().map(|note| look::note(note.clone(), cx)));
        let head = div().w_full().flex().justify_center().px(MARGIN * 2.).pt(MARGIN).pb(UNIT * 3.);
        let conversation = match &self.conversation {
            Some((conversation, _)) => gpui::AnyView::from(conversation.clone()),
            None => gpui::AnyView::from(self.home.0.clone()),
        };
        let conversation = conversation.cached(StyleRefinement::default().size_full());
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, cx.listener(|page, _, window, cx| window.focus(&page.focus, cx)))
            .child(head.child(
                div().w_full().max_w(preferences::lane(cx)).flex().flex_col().gap(UNIT).child(bar).children(notes),
            ))
            .child(div().flex_1().min_h_0().child(conversation))
    }
}
