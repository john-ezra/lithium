//! A new pane, which offers what it can show, each offer a row behind the drawing of what it opens, with the key that
//! chooses it in a chip: what is offered, in what order, and what each key does are the client library's ([`offers`]),
//! as the terminal's new pane has them.

use crate::daemons::Daemons;
use crate::feature::{Ask, BarPart, Heard, KeyState, PaneBar, View};
use crate::keys;
use crate::look::{self, MARGIN, UNIT};
use crate::parts::{self, Lit};
use crate::shown::Showing;
use gpui::{
    App, Context, EventEmitter, FocusHandle, InteractiveElement, IntoElement, Keystroke, MouseButton, ParentElement,
    Render, StatefulInteractiveElement, Styled, Window, div, px,
};
use lithium_client::keys::{Command, PaneKeys, Reach};
use lithium_client::panes::offers::{self, Aside, LauncherChoice, Offer, Offering};
use lithium_client::panes::{self, Companion};

/// As wide as the terminal's rows of 24 columns at the least.
const ROW: f32 = 320.;

pub struct Launcher {
    focus: FocusHandle,
    choosing: offers::Launcher,
}

impl Launcher {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle(), choosing: offers::Launcher::default() }
    }

    fn chose(&mut self, choice: Option<LauncherChoice>, cx: &mut Context<Self>) {
        match choice {
            Some(LauncherChoice::Chose(companion)) => cx.emit(Ask::OpenPane(companion)),
            Some(LauncherChoice::Back) => cx.emit(Ask::Close),
            None => {}
        }
        cx.notify();
    }
}

/// What the page's thread has to show in a new pane, as the library lists it.
pub fn offered(cx: &App) -> Vec<Offer> {
    let showing = Showing::global(cx);
    let Some(at) = showing.page().thread() else { return Vec::new() };
    let snapshot = Daemons::global(cx).snapshot();
    let Some(of) = snapshot.thread(at) else { return Vec::new() };
    let thread = of.thread();
    let terminal = |companion| if let Companion::Terminal(number) = companion { Some(number) } else { None };
    let open = showing.panes().companions().into_iter().filter_map(terminal);
    let list = snapshot.list();
    let side_chats = list.side_chats(at);
    let machine = snapshot.roster().name(at.machine);
    offers::offers(&Offering {
        thread: &thread,
        panes: showing.panes(),
        changes: showing.changes(cx),
        terminals: showing.views(cx),
        next_terminal: panes::new_terminal(thread.terminals.iter().copied().chain(open)),
        machine: &machine,
        child_of: &|task| snapshot.child(at.machine, task.clone()),
        side_chats: side_chats.iter().map(|(id, summary)| (*id, summary.title.as_str())).collect(),
        line: &look::one_line,
    })
}

impl EventEmitter<Ask> for Launcher {}

impl View for Launcher {
    fn key(&mut self, keystroke: &Keystroke, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(press) = keys::press(keystroke, false) else { return false };
        let (took, choice) = self.choosing.pressed(&press, &offered(cx));
        self.chose(choice, cx);
        took
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        let pane = PaneKeys { kind: Reach::LAUNCHER, over: None, holds_keys: false, running: false };
        KeyState { pane: Some(pane), ..KeyState::default() }
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }

    fn bar(&self, cx: &App) -> Option<PaneBar> {
        let search = keys::bindings(cx).key_of(Command::ChoosePane, |_| true);
        let part =
            |key| BarPart { key: Some((key, Command::ChoosePane)), words: "search".into(), short: "search".into() };
        // "New pane" as the terminal's bar says it, where lists of panes name it "Empty pane".
        let parts = search.map(part).into_iter().collect();
        Some(PaneBar { title: Some("New pane".into()), parts, ..PaneBar::default() })
    }

    /// What it offers comes of the thread's terminals, pull requests and tasks, the list's side chats and the panes
    /// open, so it draws again whenever anything moves.
    fn heard(&mut self, _heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
    }
}

impl Render for Launcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let offers = offered(cx);
        let keyed = self.focus.is_focused(window);
        let marked = self.choosing.marked(offers.len());
        let rows: Vec<_> = offers
            .into_iter()
            .enumerate()
            .map(|(at, offer)| {
                let companion = offer.companion;
                let lit = if keyed && at == marked { Lit::Marked } else { Lit::No };
                // The letter that chooses it in a chip, as a key; what kind it is, where none does, said beside it.
                let aside = match offer.aside {
                    Aside::Letter(letter) => parts::keys_on(letter, lit, cx),
                    Aside::Kind(kind) if lit == Lit::Marked => {
                        parts::aside(kind, cx).flex_none().text_color(lit.ink(cx))
                    }
                    Aside::Kind(kind) => parts::aside(kind, cx).flex_none(),
                };
                parts::row(lit, cx)
                    .id(("offer", at))
                    .w_full()
                    .cursor_pointer()
                    .child(parts::icon(super::icon(companion), lit.ink(cx)))
                    .child(div().flex_1().min_w_0().truncate().child(offer.name))
                    .child(aside)
                    .on_click(cx.listener(move |launcher, _, _, cx| {
                        launcher.choosing.point(at);
                        launcher.chose(Some(LauncherChoice::Chose(companion)), cx);
                    }))
            })
            .collect();
        div()
            .id("launcher")
            .track_focus(&self.focus)
            .size_full()
            .p(MARGIN)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .overflow_y_scroll()
            .on_mouse_down(MouseButton::Left, cx.listener(|view, _, window, cx| window.focus(&view.focus, cx)))
            .child(div().w(px(ROW)).max_w_full().flex().flex_col().gap(UNIT / 2.).children(rows))
    }
}

/// What a pane can show in place of what it shows, as "Show in this pane" lists it: what a new pane offers, then the
/// files `named`, the paths the page's replies shown name in the order they read.
pub fn offered_in_place(named: Vec<String>, cx: &App) -> Vec<Offer> {
    let mut offers = offered(cx);
    let showing = Showing::global(cx);
    let snapshot = Daemons::global(cx).snapshot();
    if let Some(of) = showing.page().thread().and_then(|at| snapshot.thread(at)) {
        offers.extend(offers::files(named, &of.thread().folder, showing.panes(), &look::one_line));
    }
    offers
}
