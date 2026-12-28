//! Which view draws each kind of pane. This is the one place a kind of pane meets its view: the shell asks [`view_of`]
//! for the view of a pane as the pane opens, and nothing else in the app names a pane's view.
//!
//! A pane is known by what it shows, a [`PaneOf`]: `Changes`, `Terminal(number)`, `Child(thread)` for a subagent or a
//! side chat, `PullRequest(id)`, `File(id)`, and `Launcher(slot)` for a new pane that offers what it can show. Two
//! panes never show the same thing, so opening what already shows gives that pane the keys instead. The `id` of a file
//! or a pull request is a handle into a table kept on the app's thread, and is neither `Send` nor `Sync`: to read a file
//! or ask after a pull request on a background task, take its path or name first (`FileId::path`, `PullRequestId::at`)
//! and send that.
//!
//! # Adding a kind of pane
//!
//! 1. Write its view in a module of its own, as any view that can show more than once is written ([`crate::feature`]):
//!    a GPUI entity that implements [`View`], made by a constructor of its own that takes what it shows, as
//!    `Terminal::new(number, window, cx)` takes its number. A kind that shows something of the page's thread, as
//!    `Changes` does, reads the thread from [`Showing::global`]. Hear what moved in [`View::heard`].
//! 2. Answer the shell's questions as a pane's view, which [`Launcher`] does in the fewest lines:
//!    - [`View::key_state`] sets `pane`, which says what the keys need of it: its `kind` (`Reach::CHANGES`,
//!      `Reach::TERMINAL`, `Reach::FILE` and so on), by which the table's commands for that kind reach it; `ending`,
//!      while it chooses among its rows, the command that ends the choosing; `holds_keys`, while a field or a question
//!      of its own keeps the keys that would else run the thread's commands; and `running`, for a terminal whose
//!      program may be running, which then keeps the key that quits.
//!    - [`View::focus`] returns, as the pane is made, a handle made in the constructor, which the view's outermost
//!      element tracks with `track_focus` and focuses on a click (`on_mouse_down`), so that it wraps every field or
//!      widget inside the view. The shell reads it then, once, to hear GPUI's focus move to that handle or anything
//!      within it; a handle made later is never heard. While a field of the view's own is up, as find's line or a
//!      comment being written, it returns that field instead, which is where typing goes: the shell focuses what it
//!      returns to give the pane the keys, and gives the focus back to it when a click within the pane lands on
//!      anything else, as a reply's text.
//!    - [`View::key`] takes the keys the view uses itself. A pane is offered keys there, never through
//!      [`View::key_at`], which is the page's.
//!    - [`View::hints`] names its keys, which the shell draws at the pane's foot whether or not it has the keys, but
//!      for a pane that shows a page, whose foot is the page's; a kind that names them in its bar, as the terminal
//!      does, names none. [`View::available`] and [`View::run`] answer for the commands that come to it, below.
//!    - A terminal sets `context.terminal_focus` in [`View::context`] while `keyed` is true, so that a rule with
//!      `"when": "terminalFocus"` in `keybindings.json` holds while it has the keys.
//!    - [`View::bar`] says what the pane's bar says beyond its name, where the terminal interface's bar for that kind
//!      says more: a title, a detail such as a folder or a path, and its parts on the right, words and keys, as a
//!      terminal's says its folder, its program's status and its keys. It is the one way a pane says more there.
//! 3. Add one arm to the `match` in [`view_of`] that makes it:
//!    `PaneOf::Terminal(number) => pane(cx.new(|cx| Terminal::new(number, window, cx)), window, cx),`
//!    or, for a kind that carries nothing, `PaneOf::Changes => pane(cx.new(|cx| Changes::new(window, cx)), window, cx),`
//!
//! 4. Add its arm to the `match` in [`icon`], with the drawing that stands for the kind in a pane's head and in a
//!    new pane's list.
//!
//! Nothing else changes: not the shell, the traits, the layout or the keys. Each `match` names every kind, so a new
//! kind of pane does not compile until it has its arms.
//!
//! A subagent's pane, [`ChildPane`], holds the conversation made for its thread. A side chat's holds the whole page made
//! for its thread, the same features the shell holds for the main one, and says so with [`View::shows_page`]. Either
//! offers each key down their layers in the order the thread's pane has them,
//! [`lithium_client::keys::ThreadPane::layers`], as the shell does for the page.
//!
//! # The commands that come to a pane's view
//!
//! While the pane has the keys, the client library's router offers a key in this order, and the same rule decides
//! where a command chosen from search or a hint runs:
//!
//! 1. A command that runs anywhere, as search, runs first, but in a terminal, whose keys are its shell's.
//! 2. A command whose row in the table reaches the pane's kind runs, and for the pane's view where the view is the one
//!    that does it ([`lithium_client::keys::Answers`]): the pane's own (`Owner::Pane`, as `HidePane`), the
//!    conversation's (`Find` in a file, `Steps` in a subagent's), and, in a subagent's or side chat's pane, the
//!    message box's and the choosers' (`Model` in a side chat). The view says whether it can now in
//!    [`View::available`] and does it in [`View::run`]; one it cannot do now runs nowhere, never on the page, and the
//!    key goes on. Of these, the workspace's (focus, zoom, close, the terminal and the new terminal) run in the shell.
//! 3. Then [`View::key`] is offered the key.
//! 4. A key no one has taken runs one of the thread's commands that the kind does not reach, as `alt+v` from Changes,
//!    on the page, which first takes the keys back to the thread's pane, as the terminal interface does. A terminal, a
//!    subagent's or side chat's pane, or one with `holds_keys` keeps these, and the key goes on to what GPUI has
//!    focused within the view, which types it.
//!
//! # What the shell does for every pane
//!
//! - It makes the view when the pane opens, as the user opens it or as the thread's kept arrangement brings it back when
//!   the thread shows again, and drops it when the pane closes or the page shows another thread. So a view keeps nothing
//!   that must outlive its pane; the client library keeps what must.
//! - It lays the pane out where the library's arrangement places it, with a hairline between panes, and draws a bar along
//!   its top that names it and fills while the pane has the keys, as the terminal interface marks the pane with the keys,
//!   and says there what the view gives in [`View::bar`]. The view draws everything under the bar, in whatever room it
//!   is given. A pane that shows a page has the page's bar in place of this one.
//! - It gives the pane the keys, as above, and takes them from a column for any change to the panes.
//! - It tells the view in [`View::closed`] as its pane closes or another takes its place, but not as the page shows
//!   another thread.
//! - The view closes its pane with [`crate::feature::Ask::Close`], and opens another with
//!   [`crate::feature::Ask::OpenPane`]. Opened while a launcher shows, the pane takes the launcher's place, the
//!   launcher with the keys first, rather than taking room of its own, so a launcher asking to open what it offers is
//!   replaced by it.
//! - It hears everything every view hears: each notice, the link moving, what shows moving, each word, and
//!   [`crate::feature::Heard::Confirmed`], with the choice made, once the user goes on with what it asked with
//!   [`crate::feature::Ask::Confirm`].

mod launcher;

use crate::changes::Changes;
use crate::child::ChildPane;
use crate::feature::{Asked, Registered, View};
use crate::parts::Icon;
use crate::pull_request::PullRequest;
use crate::shown::PaneOf;
#[cfg(doc)]
use crate::shown::Showing;
use crate::terminal::Terminal;
use crate::viewer::Viewer;
use gpui::{AppContext, Context, Entity, Window};
use launcher::Launcher;
pub use launcher::offered_in_place;

/// The view that draws a pane showing `of`, held as the shell holds every view.
pub fn view_of<S: Asked>(of: PaneOf, window: &mut Window, cx: &mut Context<S>) -> Registered {
    match of {
        PaneOf::Launcher(_) => pane(cx.new(Launcher::new), window, cx),
        PaneOf::Changes => pane(cx.new(|cx| Changes::new(window, cx)), window, cx),
        PaneOf::Terminal(number) => pane(cx.new(|cx| Terminal::new(number, window, cx)), window, cx),
        PaneOf::Child(at) => pane(cx.new(|cx| ChildPane::new(at, window, cx)), window, cx),
        PaneOf::PullRequest(id) => pane(cx.new(|cx| PullRequest::new(id, window, cx)), window, cx),
        PaneOf::File(id) => pane(cx.new(|cx| Viewer::new(id, cx)), window, cx),
    }
}

/// The drawing that stands for what a pane shows, in the pane's head and where a new pane offers it.
pub fn icon(of: PaneOf) -> Icon {
    match of {
        PaneOf::Changes => Icon::Changes,
        PaneOf::Terminal(_) => Icon::Terminal,
        PaneOf::Launcher(_) => Icon::Empty,
        PaneOf::File(_) => Icon::File,
        PaneOf::Child(_) => Icon::Chat,
        PaneOf::PullRequest(_) => Icon::PullRequest,
    }
}

fn pane<V: View, S: Asked>(view: Entity<V>, window: &mut Window, cx: &mut Context<S>) -> Registered {
    Registered::of(view, None, window, cx)
}
