//! Which view draws each kind of pane. This is the one place a kind of pane meets its view: the shell asks [`view_of`]
//! for the view of a pane as the pane opens, and nothing else in the app names a pane's view.
//!
//! A pane is known by what it shows, a [`PaneOf`]: `Changes`, `Terminal(number)`, `Child(thread)` for a subagent or a
//! side chat, `PullRequest(id)`, `File(id)`, and `Launcher(slot)` for a new pane that offers what it can show. Two
//! panes never show the same thing, so opening what already shows gives that pane the keys instead.
//!
//! # Adding a kind of pane
//!
//! 1. Write its view in a module of its own, as any view that can show more than once is written ([`crate::feature`]):
//!    a GPUI entity that implements [`View`], made by a constructor of its own that takes what it shows, as
//!    `Conversation::new(at, window, cx)` takes its thread. A kind that shows something of the page's thread, as
//!    `Changes` does, reads the thread from [`Showing::global`]. Hear what moved in [`View::heard`].
//! 2. In [`View::key_state`], set `pane` to what the keys need of it, its kind first (`Reach::CHANGES`, `Reach::FILE`,
//!    and so on), so that the table's commands for that kind reach it; give [`View::focus`] a handle the view tracks and
//!    focuses when clicked; and list its keys in [`View::hints`]. Commands the table gives to `Owner::Pane` come to the
//!    pane that has the keys, through [`View::available`] and [`View::run`].
//! 3. Add one arm to the `match` in [`view_of`], above the stand-in, that makes it:
//!    `PaneOf::Child(at) => pane(cx.new(|cx| Conversation::new(at, window, cx)), window, cx),`
//!    or, for a kind that carries nothing, `PaneOf::Changes => pane(cx.new(|cx| Changes::new(window, cx)), window, cx),`
//!
//! Nothing else changes: not the shell, the traits, the layout or the keys. Until a kind has its arm it shows
//! [`NotYet`], one muted line saying it is not in the desktop app yet.
//!
//! # What the shell does for every pane
//!
//! - It makes the view when the pane opens, as the user opens it or as the thread's kept arrangement brings it back when
//!   the thread shows again, and drops it when the pane closes or the page shows another thread. So a view keeps nothing
//!   that must outlive its pane; the client library keeps what must.
//! - It lays the pane out where the library's arrangement places it, with a hairline between panes, and draws a bar along
//!   its top that names it and fills while the pane has the keys, as the terminal interface marks the pane with the keys.
//!   A view that says more there, as a terminal says its folder, its program's status and its keys, gives it in
//!   [`View::bar`]. The view draws everything under the bar, in whatever room it is given.
//! - It gives the pane the keys: it focuses the view's [`View::focus`] when the pane takes them, and gives the pane the
//!   keys when GPUI's focus moves into the view, as a click does. A key reaches the view as the client library routes it
//!   for a pane, through [`View::key`].
//! - The view closes its pane with [`crate::feature::Ask::Close`], and opens another with
//!   [`crate::feature::Ask::OpenPane`]. It hears everything every view hears.

use crate::feature::{Ask, Asked, KeyState, Registered, View};
use crate::look::{Look, MARGIN};
use crate::shown::PaneOf;
#[cfg(doc)]
use crate::shown::Showing;
use crate::terminal::Terminal;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Render, Styled, Window, div,
};
use lithium_client::keys::{PaneKeys, Reach};

/// The view that draws a pane showing `of`, held as the shell holds every view.
pub fn view_of<S: Asked>(of: PaneOf, window: &mut Window, cx: &mut Context<S>) -> Registered {
    match of {
        PaneOf::Terminal(number) => pane(cx.new(|cx| Terminal::new(number, window, cx)), window, cx),
        _ => pane(cx.new(NotYet::new), window, cx),
    }
}

fn pane<V: View, S: Asked>(view: Entity<V>, window: &mut Window, cx: &mut Context<S>) -> Registered {
    Registered::of(view, None, window, cx)
}

/// Stands in for the view of a kind of pane the desktop app does not draw yet. To the keys it is an empty pane: the
/// keys every pane hears reach it, and none of a kind's own.
pub struct NotYet {
    focus: FocusHandle,
}

impl NotYet {
    fn new(cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle() }
    }
}

impl EventEmitter<Ask> for NotYet {}

impl View for NotYet {
    fn key_state(&self, _cx: &App) -> KeyState {
        let pane = PaneKeys { kind: Reach::LAUNCHER, ending: None, holds_keys: false, running: false };
        KeyState { pane: Some(pane), ..KeyState::default() }
    }

    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        Some(self.focus.clone())
    }
}

impl Render for NotYet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        div()
            .track_focus(&self.focus)
            .size_full()
            .p(MARGIN)
            .text_color(colors.muted)
            .on_mouse_down(MouseButton::Left, cx.listener(|view, _, window, cx| window.focus(&view.focus, cx)))
            .child("Not in the desktop app yet")
    }
}
