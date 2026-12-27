//! The thread's workspace in the middle of the window, laid out as the terminal interface lays out its own: the thread's
//! pane, which is the page with its activity line and message box, and every other pane beside or below it where the
//! thread's arrangement places it, a hairline between two. The arrangement and its rules are the client library's, in
//! [`lithium_client::panes`]. The shell keeps the page's in [`Showing`], measures the room the panes have in pixels,
//! keeps each thread's arrangement where every app keeps it, holds the view of each pane, made in [`crate::panes`],
//! and carries out the commands that open and close panes and move the keys among them.

use super::Shell;
use super::controls::Controls;
use super::dividers::Grip;
use crate::daemons::Daemons;
use crate::feature::{Heard, Registered, Remark, SaidIn, Word};
use crate::keys::{Column, Command, CommandPlace, PaneDirection};
use crate::look::{self, HAIRLINE, LINE, Look, SMALL, TEXT, UNIT};
use crate::panes;
use crate::shown::{PaneOf, Showing};
use gpui::{
    AnyElement, App, Context, EntityId, InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement,
    Pixels, SharedString, Styled, Subscription, TextRun, Window, div, font, prelude::*, px,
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

/// The terminal interface's least of 45 columns by 11 rows for a pane, at the width of a character and the height of
/// a line at the reading size, and a step of one of each. A pixel looks as tall as it is wide.
const MEASURES: Measures = Measures { thread: (360, 220), companion: (360, 220), rule: 1, aspect: 1, step: (8, 20) };

/// The height of a pane's bar.
const BAR: Pixels = px(28.);

/// How far down a page its bar reaches.
const PAGE_BAR: Pixels = px(40.);

/// What shows of the thread's pane above a pane shown alone, as the terminal keeps the thread's bar in view: the
/// page's bar, which says what the thread is.
const OVER: u16 = 48;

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

impl Shell {
    /// What the panes keep side by side, for the columns to give way to, where more than one is to show so.
    pub(super) fn panes_wanted(window: &Window, cx: &App) -> Option<u32> {
        Self::wanted_by(Showing::global(cx).panes(), window)
    }

    /// As [`Shell::panes_wanted`], were the panes arranged so.
    fn wanted_by(panes: &Panes, window: &Window) -> Option<u32> {
        let (across, down) = layout::least(panes.tree(), &MEASURES);
        let height = whole(window.viewport_size().height);
        let together = panes.has_companions() && !panes.zoomed() && down <= height;
        together.then_some(u32::from(across))
    }

    /// The room the panes have: the middle of the window, between the columns, from its top to its bottom.
    pub(super) fn space(&self, window: &Window, cx: &App) -> Space {
        self.space_for(Showing::global(cx).panes(), window)
    }

    /// As [`Shell::space`], were the panes arranged so: the columns give way to them as they need.
    pub(super) fn space_for(&self, panes: &Panes, window: &Window) -> Space {
        let viewport = window.viewport_size();
        let shared = self.frame.share(viewport.width, Self::wanted_by(panes, window));
        let dividers = [shared.threads, shared.details].into_iter().filter(|wide| *wide > px(0.)).count();
        let width = viewport.width - shared.threads - shared.details - HAIRLINE * dividers as f32;
        Space { width: whole(width), height: whole(viewport.height), measures: MEASURES }
    }

    fn laid(&self, window: &Window, cx: &App) -> PaneLayout {
        layout::lay_out(Showing::global(cx).panes(), self.space(window, cx), OVER)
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
        let spare = match shared.details > px(0.) {
            true => whole(shared.details + HAIRLINE),
            false => 0,
        };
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
            return self.tell_all(Heard::Word(&Word::Say(SaidIn::List, remark.said)), window, cx);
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

    /// The panes where the arrangement places them, over the hairlines between them.
    pub(super) fn workspace(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let laid = self.laid(window, cx);
        let keyed = self.stack(cx).companion();
        let colors = Look::global(cx).colors;
        let thread_over = laid.alone && matches!(Showing::global(cx).panes().keys(), Pane::Companion(_));
        // The page's keys line sits at the foot of the thread's pane, as the terminal draws it in the page; where only
        // that pane's bar shows, at the foot of the one pane under it.
        let footed = if thread_over { Showing::global(cx).panes().keys() } else { Pane::Thread };
        let placed: Vec<AnyElement> = laid
            .panes
            .iter()
            .map(|(pane, area)| {
                let at = div()
                    .absolute()
                    .left(px(f32::from(area.x)))
                    .top(px(f32::from(area.y)))
                    .w(px(f32::from(area.width)))
                    .h(px(f32::from(area.height)))
                    .overflow_hidden()
                    .bg(colors.background)
                    .flex()
                    .flex_col();
                let foot = self.pane_keys(*pane, *pane == footed, area, window, cx);
                let at = match pane {
                    Pane::Thread => {
                        let at = at.child(self.features.page());
                        if thread_over { at } else { at.children(self.features.page_foot(cx)) }
                    }
                    Pane::Companion(companion) => {
                        let width = px(f32::from(area.width));
                        let bar = (!self.shows_page(*pane, cx))
                            .then(|| self.bar(*companion, keyed == Some(*companion), width, window, cx));
                        let view = self.workspace.view(*companion).map(|held| held.view.clone());
                        at.children(bar).child(div().flex_1().min_h_0().children(view))
                    }
                };
                let (pane, top) = (*pane, px(f32::from(area.y)));
                // A page's bar takes a right click as any other pane's does, and as the terminal's does.
                let at = at.when(self.shows_page(pane, cx), |at| {
                    at.on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |shell, event: &MouseDownEvent, window, cx| {
                            let showing = Showing::global(cx);
                            let offers = showing.views(cx) || showing.panes().has_companions();
                            if event.position.y < top + PAGE_BAR && offers {
                                shell.keys_to(pane, window, cx);
                                shell.pane_menu(window, cx);
                            }
                        }),
                    )
                });
                at.children(foot)
                    .capture_any_mouse_down(cx.listener(move |shell, _, window, cx| shell.clicked_in(pane, window, cx)))
                    .into_any_element()
            })
            .collect();
        let keys = Showing::global(cx).panes().keys();
        // Its words take the place of a page's title, or of a pane's name.
        let remark = self.workspace.remark.as_ref().zip(laid.area(keys)).map(|(remark, area)| {
            let words = div().line_height(LINE).text_color(look::tone(remark.tone, cx)).child(remark.said.clone());
            let over = match self.shows_page(keys, cx) {
                true => look::page_head(words, cx).pb(UNIT).bg(colors.background),
                false => words.px(UNIT * 2.).py((BAR - LINE) / 2.).bg(colors.surface),
            };
            over.absolute()
                .left(px(f32::from(area.x)))
                .top(px(f32::from(area.y)))
                .w(px(f32::from(area.width)))
                .max_h(px(f32::from(area.height)))
                .overflow_hidden()
        });
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .when(!laid.alone, |room| room.bg(colors.border))
            .children(placed)
            .children(self.dividers(&laid, cx))
            .children(remark)
            .children(self.controls(&laid, cx))
    }

    /// Whether the pane shows a page: the thread's own, or a side chat's.
    pub(super) fn shows_page(&self, pane: Pane, cx: &App) -> bool {
        match pane {
            Pane::Thread => true,
            Pane::Companion(companion) => self.workspace.view(companion).is_some_and(|view| view.shows_page(cx)),
        }
    }

    /// The pane's name along its top, filled while the pane has the keys, as the terminal marks the pane with them,
    /// and what its view says there beyond its name. A click on it gives the pane the keys, and on a key does what the
    /// key does; a right click opens its pane menu.
    fn bar(&self, pane: PaneOf, lit: bool, width: Pixels, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::global(cx);
        let (colors, sans, mono) = (look.colors, look.sans.clone(), look.mono.clone());
        let said = self.workspace.view(pane).and_then(|held| held.bar(cx)).unwrap_or_default();
        let (fill, ink) = match (said.asking, lit) {
            (true, _) => (colors.warning, colors.background),
            (false, true) => (colors.highlight, colors.foreground),
            (false, false) => (colors.surface, colors.muted),
        };
        let title = said.title.clone().unwrap_or_else(|| Pane::Companion(pane).name());
        let measure = |text: &str, face: &SharedString, size: Pixels| {
            let run = TextRun { len: text.len(), font: font(face.clone()), color: ink, ..TextRun::default() };
            window.text_system().shape_line(text.to_owned().into(), size, &[run], None).width
        };
        // As the parts are drawn below: a key in the keys' face, and a gap between any two things on the line.
        let full: Pixels = said
            .parts
            .iter()
            .enumerate()
            .map(|(at, part)| {
                let key = part.key.as_ref().map_or(px(0.), |(key, _)| measure(key, &mono, SMALL) + UNIT);
                let between = if at > 0 { measure("·", &sans, SMALL) + UNIT * 2. } else { px(0.) };
                between + key + measure(&part.words, &sans, SMALL)
            })
            .sum();
        let short = full + measure(&title, &sans, TEXT) + UNIT * 8. > width;
        let parts = said.parts.iter().enumerate().map(|(at, part)| {
            let words = if short { part.short.clone() } else { part.words.clone() };
            let shown = div().id(("bar", at)).flex().gap(UNIT).when(at > 0, |shown| shown.child("·"));
            match &part.key {
                Some((key, command)) => {
                    let command = *command;
                    shown
                        .child(div().font_family(mono.clone()).text_color(ink).child(key.clone()))
                        .child(words)
                        .cursor_pointer()
                        .on_click(cx.listener(move |shell, _, window, cx| {
                            if shell.works(command, window, cx) {
                                shell.run(command, window, cx);
                            }
                        }))
                }
                None => shown.child(words),
            }
        });
        // The title and its detail read as one, "terminal · …/folder", the detail cut at its start where room runs out.
        // Without one the title gives way itself, as the terminal cuts it: a path at its start, which keeps the file's
        // name, and any other title at its end.
        let by_path = Pane::Companion(pane).named_by_path();
        let title = div()
            .min_w_0()
            .map(|title| if by_path { title.text_ellipsis_start() } else { title.text_ellipsis() })
            .when(said.detail.is_some(), |title| title.flex_none())
            .child(title);
        let named =
            div().min_w_0().overflow_hidden().flex().gap(UNIT).child(title).when_some(said.detail, |named, detail| {
                named.child(div().flex_none().child("·")).child(div().min_w_0().text_ellipsis_start().child(detail))
            });
        // Keys are lit among quiet words, as the keys line lights them, but on the warning's fill, where only one color
        // reads.
        let quiet = if said.asking { ink } else { colors.muted };
        div()
            .h(BAR)
            .flex_none()
            .flex()
            .items_center()
            .gap(UNIT * 2.)
            .px(UNIT * 2.)
            .bg(fill)
            .text_color(ink)
            .child(named)
            .child(div().flex_1())
            // Where even the short words are too many, they are cut at their end and the name gives way, as in the
            // terminal.
            .child(
                div()
                    .flex_none()
                    .max_w_full()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .flex()
                    .gap(UNIT)
                    .text_size(SMALL)
                    .text_color(quiet)
                    .children(parts),
            )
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
