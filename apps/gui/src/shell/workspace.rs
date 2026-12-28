//! The thread's workspace in the middle of the window, laid out as the terminal interface lays out its own: the thread's
//! pane, which is the page with its activity line and message box, and every other pane beside or below it where the
//! thread's arrangement places it. Each pane is a panel set into the window, with a gap between two that the pointer
//! drags. The arrangement and its rules are the client library's, in [`lithium_client::panes`]. The shell keeps the
//! page's in [`Showing`], measures the room the panes have in pixels, keeps each thread's arrangement where every app
//! keeps it, holds the view of each pane, made in [`crate::panes`], and carries out the commands that open and close
//! panes and move the keys among them.

use super::Shell;
use super::controls::Controls;
use super::dividers::Grip;
use crate::daemons::Daemons;
use crate::feature::{BarPart, Heard, PaneBar, Place, Registered, Remark, SaidIn, Word};
use crate::frame::{self, EDGE};
use crate::keys::{Column, Command, CommandPlace, PaneDirection};
use crate::look::{self, EMPHASIS, HAIRLINE, HEAD, LINE, Look, MARGIN, TEXT, UNIT};
use crate::panes;
use crate::parts::{self, Edge};
use crate::shown::{PaneOf, Showing};
use gpui::{
    AnyElement, App, Context, Div, EntityId, Font, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels,
    Styled, Subscription, TextRun, Window, div, font, prelude::*, px,
};
use lithium_client::daemons::Page;
use lithium_client::data::TerminalNumber;
use lithium_client::machine::Machine;
use lithium_client::panes::kept::{self, Layouts};
use lithium_client::panes::layout::{self, PaneLayout};
use lithium_client::panes::menu::{self, Action};
use lithium_client::panes::{
    Adjustment, Arrangement, Axis, Focus, Measures, Pane, Panes, PullRequestId, Space, Standing,
};
use std::collections::HashMap;
use std::path::Path;

/// The gap between two panes, which is what the pointer drags to move the edge between them.
const GAP: u16 = 6;

/// The terminal interface's least of 45 columns by 11 rows for a pane, at the width of a character and the height of
/// a line at the reading size, and a step of one of each. A pixel looks as tall as it is wide.
const MEASURES: Measures = Measures { thread: (360, 220), companion: (360, 220), rule: GAP, aspect: 1, step: (8, 20) };

/// The least room a pane's head gives what is said of the pane beside its title.
const DETAIL_LEAST: Pixels = px(64.);

/// The least a pane's title is cut to before a part at the head's right is left out for it.
const TITLE_LEAST: Pixels = px(120.);

/// What shows of the thread's pane above a pane shown alone, as the terminal keeps the thread's bar in view: its
/// head, which says what the thread is, and the gap under it.
fn over() -> u16 {
    whole(HEAD) + GAP
}

/// The views of the page's panes, and each thread's arrangement as kept.
pub(super) struct Workspace {
    /// The page the views are of: a terminal of one number is another thread's on another page.
    page: Page,
    views: HashMap<PaneOf, Held>,
    layouts: Layouts,
    /// Said of the key or click just made, over the pane with the keys, until the next one.
    remark: Option<Remark>,
    /// The pane menu, or resizing by key, over the pane with the keys.
    pub(super) controls: Controls,
    /// The line between two panes the pointer holds.
    pub(super) grip: Option<Grip>,
}

/// A pane's view, and what gives the pane the keys as GPUI's focus moves into the view.
struct Held {
    view: Registered,
    _focus: Option<Subscription>,
}

impl Workspace {
    pub(super) fn new(state: Option<&Path>) -> Self {
        let layouts = state.map_or_else(Layouts::kept_nowhere, Layouts::in_state);
        let (views, controls) = (HashMap::new(), Controls::Off);
        Self { page: Page::New(Machine::HERE), views, layouts, remark: None, controls, grip: None }
    }

    pub(super) fn view(&self, pane: PaneOf) -> Option<&Registered> {
        self.views.get(&pane).map(|held| &held.view)
    }

    /// The pane whose view this is.
    pub(super) fn pane_of(&self, id: EntityId) -> Option<PaneOf> {
        self.views.iter().find(|(_, held)| held.view.id == id).map(|(pane, _)| *pane)
    }

    pub(super) fn views(&self) -> impl Iterator<Item = &Registered> {
        self.views.values().map(|held| &held.view)
    }

    /// A key or a click takes away what was said of the one before.
    pub(super) fn touched(&mut self) -> bool {
        self.remark.take().is_some()
    }
}

/// The view of a pane that is gone lets go of what it held, and what was said on a side chat's page goes with it, as
/// what was said on the window's goes when the page turns.
fn put_away(pane: PaneOf, view: &Registered, window: &mut Window, cx: &mut App) {
    view.put_away(window, cx);
    if let PaneOf::Child(at) = pane
        && view.shows_page(cx)
    {
        cx.global_mut::<Showing>().clear_notes(Page::Thread(at));
    }
}

/// Whole pixels, as the arrangement counts.
fn whole(pixels: Pixels) -> u16 {
    f32::from(pixels).floor().clamp(0., f32::from(u16::MAX)) as u16
}

/// How far down the panes' room runs in the window.
fn room_down(window: &Window) -> u16 {
    whole(window.viewport_size().height - frame::top(window) - px(EDGE * 2.))
}

impl Shell {
    /// What the panes keep side by side, for the columns to give way to, where more than one is to show so.
    pub(super) fn panes_wanted(window: &Window, cx: &App) -> Option<u32> {
        Self::wanted_by(Showing::global(cx).panes(), window)
    }

    /// As [`Shell::panes_wanted`], were the panes arranged so.
    fn wanted_by(panes: &Panes, window: &Window) -> Option<u32> {
        let (across, down) = layout::least(panes.tree(), &MEASURES);
        let together = panes.has_companions() && !panes.zoomed() && down <= room_down(window);
        together.then_some(u32::from(across))
    }

    /// The room the panes have: the middle of the window, between the columns, a margin in from its top and its foot.
    pub(super) fn space(&self, window: &Window, cx: &App) -> Space {
        self.space_for(Showing::global(cx).panes(), window)
    }

    /// As [`Shell::space`], were the panes arranged so: the columns give way to them as they need.
    pub(super) fn space_for(&self, panes: &Panes, window: &Window) -> Space {
        let viewport = window.viewport_size();
        let shared = self.frame.share(viewport.width, Self::wanted_by(panes, window));
        let (_, width) = shared.middle(viewport.width);
        Space { width: whole(width), height: room_down(window), measures: MEASURES }
    }

    fn laid(&self, window: &Window, cx: &App) -> PaneLayout {
        layout::lay_out(Showing::global(cx).panes(), self.space(window, cx), over())
    }

    /// The page's panes as `change` rearranges them in the room they have; then each pane has its view, the keys go
    /// where the arrangement gives them, the thread's arrangement is kept, and every view hears what shows. As in the
    /// terminal, the column with the keys gives them back to the panes.
    pub(super) fn arrange<R>(
        &mut self,
        change: impl FnOnce(&mut Arrangement, Space) -> R,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> R {
        self.column = None;
        let space = self.space(window, cx);
        let made = cx.global_mut::<Showing>().arrange(|panes| change(panes, space));
        self.arranged(window, cx);
        made
    }

    /// What follows any change to the page's panes, the page turning to another thread's among them.
    pub(super) fn arranged(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.remark = None;
        self.fill(window, cx);
        self.keep_panes(cx);
        self.give_keys(window, cx);
        self.shown_moved(window, cx);
    }

    /// Each pane shown has its view, made for it, and each view whose pane is gone goes with it.
    fn fill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let showing = Showing::global(cx);
        let (page, shown) = (showing.page(), showing.panes().companions());
        if self.workspace.page != page {
            self.workspace.page = page;
            for (pane, held) in std::mem::take(&mut self.workspace.views) {
                put_away(pane, &held.view, window, cx);
            }
            self.reset_controls();
        }
        let closed: Vec<PaneOf> = self.workspace.views.keys().filter(|pane| !shown.contains(pane)).copied().collect();
        for pane in closed {
            if let Some(held) = self.workspace.views.remove(&pane) {
                put_away(pane, &held.view, window, cx);
                held.view.closed(cx);
            }
        }
        for pane in shown {
            if self.workspace.views.contains_key(&pane) {
                continue;
            }
            let view = panes::view_of(pane, window, cx);
            let id = view.id;
            let focus = view.focus(cx).map(|focus| {
                cx.on_focus_in(&focus, window, move |shell: &mut Self, window, cx| shell.focused(id, window, cx))
            });
            self.workspace.views.insert(pane, Held { view, _focus: focus });
        }
    }

    /// The panes give this one the keys, and nothing over them moves: as GPUI's focus moves into it, as a click does,
    /// or as a command of the thread's takes the keys back to the thread's pane. Whether they moved.
    pub(super) fn give_pane(&mut self, pane: Pane, cx: &mut Context<Self>) -> bool {
        let moved = cx.global_mut::<Showing>().arrange(|panes| panes.give(pane));
        if moved {
            self.keep_panes(cx);
            cx.notify();
        }
        moved
    }

    /// The pane takes the keys, and what has them over the panes gives them up.
    pub(super) fn keys_to(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
        self.column = None;
        cx.global_mut::<Showing>().arrange(|panes| panes.give(pane));
        self.keep_panes(cx);
        self.give_keys(window, cx);
    }

    /// A click within the pane gives it the keys before anything within hears the click, as GPUI tells of focus only
    /// as it draws, so that a control acts for its own pane: the thread's message box for the thread, a side chat's for
    /// the side chat. GPUI's focus then follows, by [`Shell::keep_focus`](super::Shell): what the click focuses within
    /// the pane keeps the keyboard if it is what the pane's view names, and gives it back to that otherwise.
    fn clicked_in(&mut self, pane: Pane, window: &mut Window, cx: &mut Context<Self>) {
        let keyed = match pane {
            Pane::Thread => self.stack(cx).thread_has_keys(),
            Pane::Companion(companion) => self.stack(cx).companion() == Some(companion),
        };
        if self.dialog.is_none() && !keyed {
            self.keys_to(pane, window, cx);
        }
    }

    /// The thread's arrangement, kept as every app keeps it, so that it comes back as the thread shows again.
    fn keep_panes(&mut self, cx: &App) {
        let showing = Showing::global(cx);
        let Some(at) = showing.page().thread() else { return };
        let snapshot = Daemons::global(cx).snapshot();
        let Some(of) = snapshot.thread(at) else { return };
        let thread = of.thread();
        let Some(started_by) = thread.started_by else { return };
        let list = snapshot.list();
        let child_of = |task: &_| snapshot.child(at.machine, Clone::clone(task));
        let side_chat =
            |id| kept::may_be_side_chat_of(id, at, &list, snapshot.thread(id).map(|of| of.thread()).as_deref());
        let kept = kept::to_keep(showing.panes(), &thread, child_of, side_chat);
        self.workspace.layouts.keep(started_by, kept.as_ref());
    }

    /// The arrangement the page's thread had when it last showed, in any app, but for what is known to be gone.
    pub(super) fn remembered(&self, page: Page, cx: &App) -> Panes {
        let Some(at) = page.thread() else { return Panes::default() };
        let snapshot = Daemons::global(cx).snapshot();
        let Some(of) = snapshot.thread(at) else { return Panes::default() };
        let thread = of.thread();
        let Some(kept) = thread.started_by.and_then(|started_by| self.workspace.layouts.panes(started_by)) else {
            return Panes::default();
        };
        let list = snapshot.list();
        let child_of = |task: &_| snapshot.child(at.machine, Clone::clone(task));
        let listed = |id| kept::listed(id, &list);
        let held = |id| snapshot.thread(id).map(|of| of.thread());
        let side_chat = |id| kept::may_be_side_chat_of(id, at, &list, held(id).as_deref());
        kept::remembered(&kept, &thread, at, Daemons::global(cx).reaches(at.machine), child_of, listed, side_chat)
    }

    /// As the view asked, or as its command opens it. A pane showing it already takes the keys.
    pub(super) fn open_pane(&mut self, pane: PaneOf, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_controls();
        self.arrange(|panes, space| panes.open(pane, space), window, cx);
    }

    /// The keys it had go to the pane beside it.
    pub(super) fn close_pane(&mut self, pane: PaneOf, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_controls();
        self.arrange(|panes, space| panes.close(pane, space), window, cx);
    }

    /// Whether the command of the panes can run where the keys are now, by the library's rule.
    pub(super) fn pane_works(&self, command: Command, window: &Window, cx: &App) -> bool {
        let showing = Showing::global(cx);
        let standing = Standing {
            stack: self.stack(cx),
            panes: showing.panes(),
            views: showing.views(cx),
            changes: showing.changes(cx),
            pull_request: current_pull_request(cx).is_some(),
            fits: layout::fits(showing.panes().tree(), self.space(window, cx)),
            reachable: Daemons::global(cx).reaches(showing.machine()),
        };
        lithium_client::panes::works(command, &standing)
    }

    pub(super) fn run_pane(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let keyed = self.stack(cx).keyed_companion();
        match command {
            Command::NextPane | Command::PreviousPane => {
                let back = command == Command::PreviousPane;
                self.arrange(|panes, _| panes.step(back), window, cx);
            }
            Command::ZoomPane => self.arrange(|panes, _| panes.zoom(), window, cx),
            Command::ChoosePane => self.choose_contents(window, cx),
            Command::SplitLeft => self.split(PaneDirection::Left, window, cx),
            Command::SplitUp => self.split(PaneDirection::Up, window, cx),
            Command::SplitRight => self.split(PaneDirection::Right, window, cx),
            Command::SplitDown => self.split(PaneDirection::Down, window, cx),
            Command::ResizePane(toward) => {
                self.arrange(|panes, space| panes.resize(toward, menu::RESIZE_STEP, space), window, cx);
            }
            Command::ClosePane => match keyed {
                // A terminal's pane ends its shell as it closes, which its view asks about first.
                Some(pane @ PaneOf::Terminal(_)) => {
                    if let Some(terminal) = self.workspace.view(pane) {
                        terminal.run(command, window, cx);
                    }
                }
                Some(pane) => self.close_pane(pane, window, cx),
                None => {}
            },
            Command::HidePane => {
                if let Some(terminal) = keyed {
                    self.pane_action(Action::Hide(terminal), window, cx);
                }
            }
            Command::MovePane(toward) => self.pane_action(Action::Arrange(Adjustment::Edge(toward)), window, cx),
            Command::SwapPane => self.pane_action(Action::Swap, window, cx),
            Command::RotateSplit => self.pane_action(Action::Arrange(Adjustment::Rotate), window, cx),
            Command::EqualizePanes => self.pane_action(Action::Arrange(Adjustment::Equalize), window, cx),
            Command::UndoArrangement => self.pane_action(Action::Undo, window, cx),
            Command::OpenIn => self.pane_action(Action::Choose, window, cx),
            Command::Resize => self.pane_action(Action::Resize, window, cx),
            Command::Changes => self.toggle_pane(PaneOf::Changes, window, cx),
            Command::Terminal => self.toggle_terminals(window, cx),
            Command::TerminalNew => self.open_pane(PaneOf::Terminal(new_terminal(cx)), window, cx),
            // The one that had the keys, which may not be the thread's latest.
            Command::PullRequest => match keyed {
                Some(pane @ PaneOf::PullRequest(_)) => self.close_pane(pane, window, cx),
                _ => {
                    if let Some(id) = current_pull_request(cx) {
                        self.toggle_pane(PaneOf::PullRequest(id), window, cx);
                    }
                }
            },
            _ => {}
        }
    }

    /// The pane with the keys shares its room with a new pane on that side, which offers what it can show. Where the
    /// panes have no room across for it, the details column gives way, as it does in the terminal.
    fn split(&mut self, toward: PaneDirection, window: &mut Window, cx: &mut Context<Self>) {
        let shared = self.frame.share(window.viewport_size().width, Self::panes_wanted(window, cx));
        let spare = whole(shared.spare());
        self.column = None;
        let split = self.arrange(|panes, space| panes.split(toward, space, spare), window, cx);
        if let Err(axis) = split {
            let refused = match axis {
                Axis::Across => "Split needs a wider window.",
                Axis::Down => "Split needs a taller window.",
            };
            self.remark(refused, window, cx);
        }
    }

    /// Says of the key or click just made why it did nothing, or what it did where nothing else shows it, where the user
    /// is and until the next one: in the projects list while it has the keys, and else over the pane that has them. What
    /// the user has to deal with later is a note on the page instead, as [`Showing::note`] leaves it.
    pub(super) fn remark(&mut self, remark: impl Into<Remark>, window: &mut Window, cx: &mut Context<Self>) {
        let remark = remark.into();
        if self.stack(cx).place() == CommandPlace::List {
            return self.tell_all(Heard::Word(&Word::Say(SaidIn::List(remark.tone), remark.said)), window, cx);
        }
        self.workspace.remark = Some(remark);
        cx.notify();
    }

    fn toggle_pane(&mut self, pane: PaneOf, window: &mut Window, cx: &mut Context<Self>) {
        match Showing::global(cx).panes().shows(pane) {
            true => self.close_pane(pane, window, cx),
            false => self.open_pane(pane, window, cx),
        }
    }

    /// Shows every terminal the thread has, or else its first; or, where any shows, none, the terminals running on.
    fn toggle_terminals(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open =
            Showing::global(cx).panes().companions().into_iter().filter(|pane| matches!(pane, PaneOf::Terminal(_)));
        let open: Vec<PaneOf> = open.collect();
        if !open.is_empty() {
            return self.arrange(|panes, space| open.iter().for_each(|pane| _ = panes.close(*pane, space)), window, cx);
        }
        let Some(at) = Showing::global(cx).page().thread() else { return };
        let snapshot = Daemons::global(cx).snapshot();
        let running = snapshot.thread(at).map(|of| of.thread().terminals.clone()).unwrap_or_default();
        let numbers = if running.is_empty() { vec![TerminalNumber(1)] } else { running };
        let shown = numbers.into_iter().map(PaneOf::Terminal);
        self.arrange(|panes, space| shown.for_each(|pane| _ = panes.open(pane, space)), window, cx);
    }

    /// Where the focus key toward that side takes the keys from what has them, by the library's rule.
    pub(super) fn focus_to(&self, toward: PaneDirection, window: &Window, cx: &App) -> Option<Focus> {
        let shared = self.frame.share(window.viewport_size().width, Self::panes_wanted(window, cx));
        let list = shared.threads > px(0.);
        let asks = self.list_asks(cx);
        let keys = Showing::global(cx).panes().keys();
        let details = shared.details > px(0.);
        lithium_client::panes::focus_to(self.stack(cx), &self.laid(window, cx), keys, toward, list, asks, details)
    }

    pub(super) fn focus(&mut self, toward: PaneDirection, window: &mut Window, cx: &mut Context<Self>) {
        match self.focus_to(toward, window, cx) {
            Some(Focus::List) => {
                self.column = Some(Column::Threads);
                self.give_keys(window, cx);
            }
            Some(Focus::Details) => {
                self.column = Some(Column::Details);
                self.give_keys(window, cx);
            }
            Some(Focus::Pane(pane)) => self.keys_to(pane, window, cx),
            Some(Focus::Panes(edge)) => {
                let pane = self.laid(window, cx).entered(edge, Showing::global(cx).panes().keys());
                self.keys_to(pane, window, cx);
            }
            None => {}
        }
    }

    /// The panes where the arrangement places them, each a panel, with what drags the gaps between them and what is up
    /// over them.
    pub(super) fn workspace(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let laid = self.laid(window, cx);
        let keys = Showing::global(cx).panes().keys();
        let stack = self.stack(cx);
        let thread_over = laid.alone && matches!(keys, Pane::Companion(_));
        // Where one pane shows, there is nothing to tell the one with the keys from.
        let several = !laid.alone && laid.panes.len() > 1;
        // The page's keys line sits at the foot of the thread's pane, as the terminal draws it in the page; where only
        // that pane's head shows, at the foot of the one pane under it.
        let footed = if thread_over { keys } else { Pane::Thread };
        let placed: Vec<AnyElement> = laid
            .panes
            .iter()
            .enumerate()
            .map(|(at, (pane, area))| {
                let pane = *pane;
                let said = match pane {
                    Pane::Thread => None,
                    Pane::Companion(companion) => self.workspace.view(companion).and_then(|held| held.bar(cx)),
                };
                let keyed = match pane {
                    Pane::Thread => stack.thread_has_keys(),
                    Pane::Companion(companion) => stack.companion() == Some(companion),
                };
                let edge = match said.as_ref().is_some_and(|said| said.asking) {
                    true => Edge::Asking,
                    false if several && keyed => Edge::Keyed,
                    false => Edge::Rest,
                };
                let foot = self.pane_keys(pane, pane == footed, area, window, cx);
                let width = px(f32::from(area.width));
                // What the shell draws in a pane, its head and its keys, is named apart from the same in the next
                // pane, or a click on a key or a choice would reach only the pane drawn first.
                let holds = div().id(("pane", at)).relative().size_full().flex().flex_col();
                let holds = match pane {
                    Pane::Thread if matches!(Showing::global(cx).page(), Page::New(_)) => {
                        // Balance the space below the header around the box. The space below it
                        // shrinks first so the greeting still fits in a short pane.
                        let prompt = crate::home::prompt_height();
                        let page = self.features.page().flex_basis(HEAD + prompt).min_h(HEAD);
                        let message = self.features.at(Place::MessageBox).map(|field| field.view.clone());
                        let below = div()
                            .flex_1()
                            .flex_basis(prompt)
                            .flex_shrink(look::GIVES_WAY)
                            .min_h(look::SMALL_LINE)
                            .children(foot);
                        holds.child(page).children(message).child(below)
                    }
                    Pane::Thread => {
                        let holds = holds.child(self.features.page());
                        if thread_over { holds } else { holds.children(self.features.page_foot(cx)).children(foot) }
                    }
                    Pane::Companion(companion) => {
                        let head = (!self.shows_page(pane, cx))
                            .then(|| self.head(companion, said.unwrap_or_default(), width, window, cx));
                        let view = self.workspace.view(companion).map(|held| held.view.clone());
                        holds.children(head).child(div().flex_1().min_h_0().children(view)).children(foot)
                    }
                };
                // A page draws its own head, which takes a right click as any other pane's does, and as the
                // terminal's does.
                let menu = self.shows_page(pane, cx).then(|| {
                    div().absolute().top_0().left_0().right_0().h(HEAD).on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |shell, _, window, cx| {
                            let showing = Showing::global(cx);
                            if showing.views(cx) || showing.panes().has_companions() {
                                shell.keys_to(pane, window, cx);
                                shell.pane_menu(window, cx);
                            }
                        }),
                    )
                });
                let remark =
                    self.workspace.remark.as_ref().filter(|_| pane == keys).map(|remark| said_over(remark, cx));
                // Only the head of the thread's pane shows over a pane shown alone, the gap under it.
                let high = if thread_over && pane == Pane::Thread { HEAD } else { px(f32::from(area.height)) };
                parts::pane(holds.children(menu).children(remark), edge, cx)
                    .absolute()
                    .left(px(f32::from(area.x)))
                    .top(px(f32::from(area.y)))
                    .w(width)
                    .h(high)
                    .capture_any_mouse_down(cx.listener(move |shell, _, window, cx| shell.clicked_in(pane, window, cx)))
                    .into_any_element()
            })
            .collect();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .children(placed)
            .children(self.dividers(&laid, cx))
            .children(self.controls(&laid, cx))
    }

    /// Whether the pane shows a page: the thread's own, or a side chat's.
    pub(super) fn shows_page(&self, pane: Pane, cx: &App) -> bool {
        match pane {
            Pane::Thread => true,
            Pane::Companion(companion) => self.workspace.view(companion).is_some_and(|view| view.shows_page(cx)),
        }
    }

    /// A click on a value of the choice in the pane's head: the pane takes the keys and its view turns to the value.
    fn choose_in(&mut self, pane: PaneOf, value: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.keys_to(Pane::Companion(pane), window, cx);
        if let Some(view) = self.workspace.view(pane) {
            view.chose(value, window, cx);
        }
    }

    /// The head of a pane beside the thread: its kind's icon, its name, what its view says of it, and at the right
    /// what its view says there, a key in its chip, then the choice its view offers and how what it shows stands. A
    /// name too long for the head gives way to them, down to a least, and then what is said is left out from the
    /// last; the choice and the standing stay, the standing's words cut where they would take the name's least. One
    /// that asks is named in the warning's color. A click on it gives the pane the keys, on a key does what the key
    /// does, and on the choice turns the view to the value clicked; a right click opens its pane menu.
    fn head(&self, pane: PaneOf, said: PaneBar, width: Pixels, window: &Window, cx: &mut Context<Self>) -> Div {
        let look = Look::global(cx);
        let (colors, sans) = (look.colors, look.sans.clone());
        let (ink, quiet) = match said.asking {
            true => (colors.warning, colors.warning),
            false => (colors.foreground, colors.muted),
        };
        let title = said.title.clone().unwrap_or_else(|| Pane::Companion(pane).name());
        let titled = {
            let face = Font { weight: EMPHASIS, ..font(sans) };
            let run = TextRun { len: title.len(), font: face, ..TextRun::default() };
            window.text_system().shape_line(title.clone().into(), TEXT, &[run], None).width
        };
        let (gap, between) = (UNIT * 2.5, UNIT * 3.);
        // What the head has beside its own room and the icon.
        let within = width - MARGIN - UNIT * 3. - look::ICON - gap * 2.;
        // The choice and the standing, which always show, each with the room before it. The standing has at most what
        // the title at its least and the choice leave, and its words are cut to that, as a thread waiting on a long
        // command's are.
        let choice = said.choice.as_ref().map(|choice| parts::choice_wide(&choice.values, window, cx) + between);
        let choice = choice.unwrap_or_default();
        let standing_most = (within - titled.min(TITLE_LEAST) - choice - between).max(px(0.));
        let standing = said.standing.as_ref();
        let standing = standing.map(|stands| parts::pill_wide(&stands.words, stands.mark.is_some(), window, cx));
        let stays = choice + standing.map_or(px(0.), |wide| wide.min(standing_most) + between);
        // What that leaves for the parts at the head's right: `room` beside the whole title, and `most` once the
        // title has given way as far as it does.
        let room = within - titled - stays;
        let most = room + titled - titled.min(TITLE_LEAST);
        let wide = |part: &BarPart, words: &str| match &part.key {
            Some((key, _)) => parts::hint_wide(key, words, window, cx),
            None => parts::aside_wide(words, window, cx),
        };
        let spread = |widths: &[Pixels]| {
            widths.iter().fold(px(0.), |sum, wide| sum + *wide) + between * widths.len().saturating_sub(1) as f32
        };
        // Each in full where all of them fit beside the whole title, and else each in its short form; then as many,
        // from the first, as fit whole beside the title at its least, so that no key is cut through.
        let full: Vec<Pixels> = said.parts.iter().map(|part| wide(part, &part.words)).collect();
        let short = spread(&full) > room;
        let widths = if short { said.parts.iter().map(|part| wide(part, &part.short)).collect() } else { full };
        let kept = (0..=widths.len()).rev().find(|kept| spread(&widths[..*kept]) <= most).unwrap_or(0);
        // The detail has what they leave beside the whole title, and goes where that is too little to say anything
        // in.
        let left = room - spread(&widths[..kept]) - gap;
        let stated = said.parts.iter().take(kept).enumerate().map(|(at, part)| {
            let words = if short { part.short.clone() } else { part.words.clone() };
            match &part.key {
                Some((key, command)) => {
                    let command = *command;
                    parts::hint(key, words, cx).id(("head", at)).flex_none().cursor_pointer().on_click(cx.listener(
                        move |shell, _, window, cx| {
                            if shell.works(command, window, cx) {
                                shell.run(command, window, cx);
                            }
                        },
                    ))
                }
                None => parts::aside(words, cx).id(("head", at)).flex_none(),
            }
        });
        // The title and its detail read as one, the detail cut at its start where room runs out. Without one the title
        // gives way itself, as the terminal cuts it: a path at its start, which keeps the file's name, and any other
        // title at its end.
        let detail = said.detail.filter(|_| left >= DETAIL_LEAST);
        let detail = detail.map(|detail| parts::aside(detail, cx).min_w_0().text_ellipsis_start());
        let by_path = Pane::Companion(pane).named_by_path();
        let title = div()
            .min_w_0()
            .font_weight(EMPHASIS)
            .text_color(ink)
            .map(|title| if by_path { title.text_ellipsis_start() } else { title.text_ellipsis() })
            .when(detail.is_some(), |title| title.flex_none())
            .child(title);
        let named = div().flex_1().min_w_0().overflow_hidden().flex().items_center().gap(gap);
        let choice = said.choice.map(|choice| {
            let shell = cx.weak_entity();
            let clicked = move |value, window: &mut Window, cx: &mut App| {
                _ = shell.update(cx, |shell, cx| shell.choose_in(pane, value, window, cx));
            };
            parts::choice(&choice.values, choice.in_force, clicked, cx)
        });
        let standing = said.standing.map(|stands| {
            parts::pill(cx)
                .max_w(standing_most)
                .children(stands.mark.map(|mark| parts::small_mark(mark, cx)))
                .child(div().min_w_0().truncate().text_color(look::tone(stands.tone, cx)).child(stands.words))
        });
        let stated = div().flex_none().flex().items_center().gap(between).children(stated);
        parts::head(cx)
            .child(parts::icon(panes::icon(pane), quiet))
            .child(named.child(title).children(detail))
            .child(stated.children(choice).children(standing))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |shell, _, window, cx| shell.keys_to(Pane::Companion(pane), window, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |shell, _, window, cx| {
                    shell.keys_to(Pane::Companion(pane), window, cx);
                    shell.pane_menu(window, cx);
                }),
            )
    }
}

/// What was said of the key or click just made, over the head of the pane with the keys, whose place its words take:
/// as high as the head, and higher where they run over a line.
fn said_over(remark: &Remark, cx: &App) -> Div {
    let tones = Look::global(cx).tones;
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .min_h(HEAD)
        .max_h_full()
        .overflow_hidden()
        .pl(MARGIN)
        .pr(UNIT * 3.)
        .py((HEAD - LINE) / 2.)
        .bg(tones.pane)
        .border_b(HAIRLINE)
        .border_color(tones.line)
        .text_color(look::tone(remark.tone, cx))
        .child(remark.said.clone())
}

/// The terminal a new one opens as, of the page's thread: one neither running nor shown.
fn new_terminal(cx: &App) -> TerminalNumber {
    let showing = Showing::global(cx);
    let at = showing.page().thread();
    let running = at.and_then(|at| Daemons::global(cx).snapshot().thread(at)).map(|of| of.thread().terminals.clone());
    let open = showing.panes().companions().into_iter().filter_map(|pane| match pane {
        PaneOf::Terminal(number) => Some(number),
        _ => None,
    });
    lithium_client::panes::new_terminal(running.unwrap_or_default().into_iter().chain(open))
}

/// The pull request of the page's thread a pane would show.
fn current_pull_request(cx: &App) -> Option<PullRequestId> {
    let at = Showing::global(cx).page().thread()?;
    let of = Daemons::global(cx).snapshot().thread(at)?;
    of.thread().current_pull_request().map(PullRequestId::of)
}
