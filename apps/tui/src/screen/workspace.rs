//! A layout can be undone while its views still exist. Leaving the page releases the views on their own machine.
//! Only an explicit close or replacement can discard an unused side chat.

use super::*;
use crate::companions::{self, PaneDrawFacts};
use crate::focus::takes_keys_in_panes;
use crate::launcher::Offer;
use crate::panes::{Axis, Panes, StoredChild};
use lithium_client::data::TerminalNumber;
use lithium_client::keys::Hint;
use std::collections::BTreeSet;

/// T3 Code's placeholder for a side chat's composer, whose own words ask anything.
pub(super) const SIDE_CHAT_PLACEHOLDER: &str = "Ask a side question";

pub(super) struct Layout {
    current: Panes,
    undo: Option<Panes>,
    /// Why the pane that has the keys was not split, until the next key or click.
    refused: View,
    refused_text: Text,
}

// Let focus and drawing inspect the tree. Every change to it goes through this module.
impl std::ops::Deref for Layout {
    type Target = Panes;

    fn deref(&self) -> &Panes {
        &self.current
    }
}

#[derive(Clone, Copy)]
pub(super) enum Adjustment {
    Edge(PaneDirection),
    Exchange(Pane),
    Rotate,
    Equalize,
}

impl Layout {
    pub(super) fn new(app: &App, main: &View) -> Self {
        let refused_text = Text::new(app, "").wrap(WrapMode::None);
        let refused = View::new(app).absolute().height(1).z_index(1).child(&refused_text).visible(false);
        main.add(&refused);
        Self { current: Panes::default(), undo: None, refused, refused_text }
    }

    pub(super) fn clear_refusal(&self) {
        self.refused.visible(false);
    }

    pub(super) fn can_undo(&self) -> bool {
        self.undo.is_some()
    }

    pub(super) fn begin_resize(&mut self) {
        self.undo = Some(self.current.clone());
    }

    pub(super) fn resize(&mut self, dir: PaneDirection, step: u16, width: u16, height: u16) -> bool {
        frame::fits(self.tree(), width, height) && self.current.resize(dir, step, width, height)
    }

    pub(super) fn cancel_drag(&mut self, original: Panes) {
        self.current = original;
    }

    pub(super) fn drag(&mut self, layout: Panes, finished: Option<Panes>) {
        self.current = layout;
        if let Some(original) = finished
            && self.current != original
        {
            self.undo = Some(original);
        }
    }
}

impl Screen {
    /// The pane is drawn again only where the key changed it, since a running terminal leaves its keys to its emulator.
    pub(super) fn pane_key(&mut self, app: &App, companion: Companion, key: &KeyEvent) -> bool {
        let Some(pane) = self.companions.get(companion) else { return false };
        let reaches = Reaches::of(pane);
        let holds = pane.holds_keys();
        let pressed = self.command_key(app, key, |command| reaches.pane(command));
        match pressed {
            KeyResolution::Runs(_) => return true,
            // A move with nowhere to go is not the pane's key either, which in the terminal would be its shell's.
            KeyResolution::Idle if self.moves(key) => return true,
            _ => {}
        }
        let (keyed, _) = self.lend_panes(app, |companions, around| {
            companions.lend(companion, around, |pane, around| pane.key(app, key, around))
        });
        let Some(keyed) = keyed else { return false };
        if keyed.changed() {
            self.marks.pane(app, companion);
        }
        if keyed.took() || holds {
            return keyed.took();
        }
        matches!(self.command_key(app, key, |command| reaches.thread(command)), KeyResolution::Runs(_))
    }

    pub(super) fn pane_at(&self, event: &MouseEvent) -> Option<Pane> {
        let listed_over = self.stack().column() == Some(Column::Threads) && self.columns.threads == 0;
        if self.stack().dialog().is_some() || listed_over {
            return None;
        }
        let (x, y) = (f64::from(event.x), f64::from(event.y));
        self.laid.panes.iter().map(|(pane, _)| *pane).find(|pane| match pane {
            Pane::Thread => self.page.view.rect().contains(x, y),
            Pane::Companion(companion) => self.companion_view(*companion).0.rect().contains(x, y),
        })
    }

    pub(super) fn thread_covered(&self) -> bool {
        self.laid.alone && matches!(self.panes.keys(), Pane::Companion(_))
    }

    pub(super) fn terminal_focused(&mut self, app: &App, number: TerminalNumber) {
        if self.companions.terminals().get(&number).is_some_and(TerminalPage::has_focus) {
            self.keys_to(app, Pane::Companion(Companion::Terminal(number)));
        }
    }

    /// Whatever has the keys, so that the rows stay as they are under a view that takes them.
    pub(super) fn panes_said(&self) -> Vec<details::PaneEntry> {
        let hidden = match &*self.page.shown {
            PageContents::Thread(conversation) => conversation
                .borrow()
                .thread()
                .terminals
                .iter()
                .filter(|n| !self.panes.shows(Companion::Terminal(**n)))
                .count(),
            _ => 0,
        };
        let views = self.has_views();
        let rows = [
            (Command::PaneMenu, "Pane menu", false, views),
            (Command::SplitRight, "New pane", self.panes.vacant().is_some(), views),
            (Command::Changes, "Changes", self.panes.shows(Companion::Changes), self.has_changes()),
            (Command::Terminal, "Terminal", !self.companions.terminals().is_empty(), views),
        ];
        let bindings = self.keys.borrow();
        let said = rows.into_iter().filter(|row| row.3).map(|(command, name, open, _)| details::PaneEntry {
            name: if command == Command::Terminal && hidden > 0 {
                format!("Terminal · {hidden} hidden")
            } else {
                name.to_owned()
            },
            command,
            key: bindings.key_of(command, |other| other == command),
            open,
        });
        said.collect()
    }

    /// Whether the thread shown has views to show beside it, whatever has the keys.
    pub(super) fn has_views(&self) -> bool {
        self.reachable() && matches!(*self.page.shown, PageContents::Thread(_))
    }

    pub(super) fn has_changes(&self) -> bool {
        self.has_views() && !self.alone()
    }

    pub(super) fn pane_works(&self, app: &App, command: Command) -> bool {
        let stack = self.stack();
        match command {
            Command::NextPane | Command::PreviousPane | Command::ZoomPane => {
                stack.panes_have_the_screen() && self.panes.has_companions()
            }
            Command::ChoosePane => self.has_views() && matches!(stack.companion(), Some(Companion::Launcher(_))),
            Command::PaneMenu => stack.panes_have_the_screen() && (self.has_views() || self.panes.has_companions()),
            Command::SplitLeft | Command::SplitUp | Command::SplitRight | Command::SplitDown => {
                stack.panes_have_the_screen() && self.has_views()
            }
            // In the terminal its key closes the shell, and the thread's pane is never closed.
            Command::ClosePane => {
                stack.companion().is_some_and(|companion| !matches!(companion, Companion::Terminal(_)))
            }
            // Only where the panes show side by side, zoomed or not.
            Command::ResizePane(_) => {
                let (middle, height) = self.panes_room(app);
                let fits = frame::fits(self.panes.tree(), middle, height);
                stack.panes_have_the_screen() && self.panes.has_companions() && fits
            }
            // A pane's own key closes it whether the daemon can be reached or not.
            Command::Changes => stack.companion() == Some(Companion::Changes) || self.has_changes(),
            Command::PullRequest => {
                let in_one = matches!(stack.companion(), Some(Companion::PullRequest(_)));
                in_one || (self.has_views() && self.current_pull_request().is_some())
            }
            Command::Terminal => stack.in_terminal() || self.has_views(),
            Command::TerminalNew => stack.in_terminal() && self.reachable(),
            _ => false,
        }
    }

    pub(super) fn run_pane(&mut self, app: &App, command: Command, had_keys: Option<Companion>) {
        match command {
            Command::NextPane | Command::PreviousPane => self.step_pane(app, command == Command::PreviousPane),
            Command::ZoomPane => self.zoom_pane(app),
            Command::ChoosePane => self.choose_contents(app),
            Command::PaneMenu => self.pane_menu(app),
            Command::SplitLeft => self.split(app, PaneDirection::Left),
            Command::SplitUp => self.split(app, PaneDirection::Up),
            Command::SplitRight => self.split(app, PaneDirection::Right),
            Command::SplitDown => self.split(app, PaneDirection::Down),
            Command::ClosePane => {
                if let Some(companion) = self.stack().companion() {
                    self.close_companion(app, companion);
                }
            }
            Command::ResizePane(toward) => self.resize_pane(app, toward),
            Command::Changes if self.panes.shows(Companion::Changes) => self.close_companion(app, Companion::Changes),
            Command::Changes => self.open_pane(app, Companion::Changes),
            Command::PullRequest => self.toggle_pull_request(app, had_keys),
            Command::Terminal => self.toggle_terminals(app),
            Command::TerminalNew => self.new_terminal(app),
            _ => {}
        }
    }

    pub(super) fn leave_panes(&mut self, app: &App) -> bool {
        self.reset_arrangement();
        let companions = self.panes.current.close_all();
        for companion in &companions {
            self.release_companion(app, *companion);
        }
        !companions.is_empty()
    }

    /// A question of the screen's own goes unanswered with the arrangement it was asked over, whatever it asked.
    pub(super) fn reset_arrangement(&mut self) {
        self.panes.undo = None;
        self.controls.reset();
        self.confirming.withdraw();
    }

    fn step_pane(&mut self, app: &App, back: bool) {
        if self.panes.current.step(back) {
            self.reveal(app);
        }
    }

    fn zoom_pane(&mut self, app: &App) {
        self.panes.current.zoom();
        self.reveal(app);
    }

    pub(super) fn enter_panes(&mut self, app: &App, edge: PaneDirection) {
        let pane = self.laid.entered(edge, self.panes.keys());
        self.panes.current.give(pane);
        self.reveal(app);
    }

    fn resize_pane(&mut self, app: &App, toward: PaneDirection) {
        let (width, height) = self.panes_room(app);
        let before = self.panes.current.clone();
        if self.panes.current.resize(toward, RESIZE_STEP, width, height) {
            self.panes.undo = Some(before);
            self.reveal(app);
        }
    }

    pub(super) fn arrange_panes(&mut self, app: &App, change: Adjustment) {
        let (w, h) = self.panes_room(app);
        let before = self.panes.current.clone();
        match change {
            Adjustment::Edge(dir) => self.panes.current.move_to(dir, w, h),
            Adjustment::Exchange(target) => self.panes.current.swap(target),
            Adjustment::Rotate => self.panes.current.rotate(),
            Adjustment::Equalize => self.panes.current.equalize(),
        }
        if !frame::fits(self.panes.tree(), self.panes_room(app).0, h) && !matches!(change, Adjustment::Exchange(_)) {
            self.panes.current = before;
            return self.refuse_layout(app, "Not enough room for this arrangement.");
        }
        self.panes.undo = Some(before);
        self.reveal(app);
    }

    pub(super) fn chooser_offers(&self, app: &App) -> Vec<Offer> {
        let mut offers = self.offers(app);
        self.offer_files(app, &mut offers);
        offers
    }

    pub(super) fn restore_layout(&mut self, app: &App) {
        if let Some(before) = self.panes.undo.take() {
            let now = self.panes.companions();
            let was = before.companions();
            for c in now.iter().filter(|c| !was.contains(c)) {
                self.release_companion(app, *c);
            }
            for c in was.iter().filter(|c| !now.contains(c)) {
                self.engage(app, *c);
            }
            self.panes.current = before;
        }
        self.reveal(app);
    }

    pub(super) fn replace_view(&mut self, app: &App, old: Companion, new: Companion, end: bool) {
        if !self.has_views() || !self.panes.shows(old) || self.panes.shows(new) {
            return;
        }
        if end && let Companion::Terminal(number) = old {
            let Some(id) = self.shown_id() else { return };
            if self.daemons.close_terminal(lithium_client::commands::terminal::TerminalAt::new(id, number)).is_err() {
                return self.refuse_layout(app, "Could not close this terminal.");
            }
        }
        self.reset_arrangement();
        self.engage(app, new);
        self.panes.current.replace(old, new);
        self.release_replaced(app, old);
        self.reveal(app);
    }

    pub(super) fn keys_to(&mut self, app: &App, pane: Pane) {
        if self.panes.current.give(pane) && !self.stack().covered() {
            self.reveal(app);
        }
    }

    fn split(&mut self, app: &App, toward: PaneDirection) {
        let (middle, height) = self.panes_room(app);
        let before = self.panes.current.clone();
        let spare = self.share(app, false).details;
        let split = self.panes.current.split(toward, middle, height).or_else(|axis| {
            if spare > 0 && axis == Axis::Across {
                self.panes.current.split(toward, middle + spare, height)
            } else {
                Err(axis)
            }
        });
        let refused = match split {
            Ok(empty) => {
                self.panes.undo = Some(before);
                self.engage(app, empty);
                return self.reveal(app);
            }
            Err(Axis::Across) => format!("Split needs {} columns.", 2 * frame::COMPANION_LEAST + frame::RULE),
            Err(Axis::Down) => format!("Split needs {} rows.", 2 * frame::COMPANION_ROWS + frame::RULE),
        };
        self.refuse_layout(app, &refused);
    }

    fn refuse_layout(&mut self, app: &App, refused: &str) {
        let Some(Area { x, y, width, .. }) = self.laid.area(self.panes.keys()) else { return };
        let theme = app.theme();
        let said = cut_end(app, &format!(" {refused}"), usize::from(width));
        self.panes.refused_text.fg(theme.error).set_text(said);
        self.panes.refused.position(Edge::Left, x).position(Edge::Top, y).width(width).bg(theme.surface).visible(true);
    }

    pub(super) fn open_pane(&mut self, app: &App, companion: Companion) {
        match companion {
            Companion::Changes => {
                if self.has_views() {
                    self.engage(app, Companion::Changes);
                    self.open_companion(app, Companion::Changes);
                }
            }
            Companion::Terminal(number) => self.open_terminal(app, number),
            Companion::Child(id) => self.open_beside(app, id),
            Companion::PullRequest(id) => self.open_pull_request(app, id),
            Companion::File(id) => self.open_file(app, id, None),
            // Opened by splitting a pane, which it then fills.
            Companion::Launcher(_) => {}
        }
    }

    /// As T3 Code opens a subagent in its panel unless asked for its main view.
    pub(super) fn open_beside(&mut self, app: &App, id: ThreadAt) {
        let companion = Companion::Child(id);
        if self.panes.shows(companion) {
            self.panes.current.give(Pane::Companion(companion));
            return self.reveal(app);
        }
        // Before its pane is laid out, which places only the children's panes there are.
        self.engage(app, companion);
        self.open_companion(app, companion);
    }

    fn toggle_pull_request(&mut self, app: &App, had_keys: Option<Companion>) {
        match had_keys {
            // The one that had the keys, which may not be the thread's latest.
            Some(pane @ Companion::PullRequest(_)) => self.close_companion(app, pane),
            _ => {
                if let Some(id) = self.current_pull_request() {
                    match self.panes.shows(Companion::PullRequest(id)) {
                        true => self.close_companion(app, Companion::PullRequest(id)),
                        false => self.open_pull_request(app, id),
                    }
                }
            }
        }
    }

    fn new_terminal(&mut self, app: &App) {
        self.open_terminal(app, self.next_terminal());
    }

    fn toggle_terminals(&mut self, app: &App) {
        if self.companions.terminals().is_empty() {
            self.show_terminals(app);
        } else {
            self.hide_terminals(app);
        }
    }

    /// As T3 Code's drawer shows every terminal the thread has, or else starts its first.
    fn show_terminals(&mut self, app: &App) {
        let PageContents::Thread(conversation) = &*self.page.shown else { return };
        let running = conversation.borrow().thread().terminals.clone();
        if !self.reachable() {
            return;
        }
        let numbers = if running.is_empty() { vec![TerminalNumber(1)] } else { running };
        let shown: Vec<Companion> = numbers.into_iter().map(Companion::Terminal).collect();
        for &companion in &shown {
            self.engage(app, companion);
        }
        self.open_companions(app, shown);
    }

    /// They run on, as they do behind T3 Code's drawer hidden.
    fn hide_terminals(&mut self, app: &App) {
        let terminals = self.companions.terminals().keys();
        let shown: Vec<Companion> = terminals.map(|number| Companion::Terminal(*number)).collect();
        self.close_companions(app, shown);
    }

    /// Opening a number that does not run starts a terminal of that number.
    fn open_terminal(&mut self, app: &App, number: TerminalNumber) {
        let companion = Companion::Terminal(number);
        if self.panes.shows(companion) {
            return self.keys_to(app, Pane::Companion(companion));
        }
        if self.has_views() {
            self.engage(app, companion);
            self.open_companion(app, companion);
        }
    }

    /// As T3 Code numbers a new one: the least that neither runs nor shows.
    fn next_terminal(&self) -> TerminalNumber {
        let running = match &*self.page.shown {
            PageContents::Thread(conversation) => conversation.borrow().thread().terminals.clone(),
            PageContents::New(_) => Vec::new(),
        };
        let open = self.companions.terminals().keys().copied();
        let taken: BTreeSet<TerminalNumber> = running.into_iter().chain(open).collect();
        taken
            .into_iter()
            .fold(TerminalNumber(1), |next, number| if number == next { TerminalNumber(next.0 + 1) } else { next })
    }

    /// As T3 Code opens the one its panel is asked for: beside the thread, or given the keys where it shows.
    pub(super) fn open_pull_request(&mut self, app: &App, id: PullRequestId) {
        let companion = Companion::PullRequest(id);
        if self.panes.shows(companion) {
            return self.keys_to(app, Pane::Companion(companion));
        }
        self.engage(app, companion);
        if self.companions.get(companion).is_some() {
            self.open_companion(app, companion);
        }
    }

    fn current_pull_request(&self) -> Option<PullRequestId> {
        let PageContents::Thread(conversation) = &*self.page.shown else { return None };
        conversation.borrow().thread().current_pull_request().map(PullRequestId::of)
    }

    /// As T3 Code opens a file its panel is asked for: in a pane of its own beside the thread, or given the keys where
    /// it shows, at the line asked for.
    pub(super) fn open_file(&mut self, app: &App, id: FileId, line: Option<u32>) {
        let companion = Companion::File(id);
        let shows = self.panes.shows(companion);
        if !shows {
            self.engage(app, companion);
        }
        if let (Some(pane), Some(line)) = (self.companions.file_mut(id), line) {
            pane.show_line(line);
        }
        if shows {
            self.keys_to(app, Pane::Companion(companion));
            self.marks.pane(app, companion);
        } else {
            self.open_companion(app, companion);
        }
    }

    fn open_companion(&mut self, app: &App, companion: Companion) {
        self.open_companions(app, [companion]);
    }

    /// Laid out and drawn once all are placed, so that none is sized or opened for a layout between two of them.
    fn open_companions(&mut self, app: &App, companions: impl IntoIterator<Item = Companion>) {
        let (middle, height) = self.panes_room(app);
        self.reset_arrangement();
        for companion in companions {
            if let Some(replaced) = self.panes.current.open(companion, middle, height) {
                self.release_companion(app, replaced);
            }
        }
        self.reveal(app);
    }

    /// What a companion needs, once among the panes, to show what it shows; [`Screen::release_companion`] undoes it.
    /// A terminal opens as it is drawn with room.
    fn engage(&mut self, app: &App, companion: Companion) {
        if self.shown_id().is_none() {
            return;
        }
        self.with_panes(app, |companions, around| companions.engage(app, companion, around));
        if let Companion::Child(id) = companion {
            self.listen_to_side_chat(id);
            self.open_child(app, id);
        }
    }

    /// A pane closing itself gives the keys as T3 Code does: a terminal to the terminal after it among those open, or
    /// else to the one before, and any other to the pane beside it.
    pub(super) fn close_itself(&mut self, app: &App, companion: Companion) {
        let Companion::Terminal(number) = companion else { return self.close_companion(app, companion) };
        let terminal = |companion| match companion {
            Companion::Terminal(number) => Some(number),
            _ => None,
        };
        let open: Vec<TerminalNumber> = self.panes.companions().into_iter().filter_map(terminal).collect();
        let at = open.iter().position(|open| *open == number);
        let next = at.and_then(|at| open.get(at + 1).or_else(|| open.get(at.checked_sub(1)?)).copied());
        self.close_companion(app, Companion::Terminal(number));
        if let Some(next) = next {
            self.keys_to(app, Pane::Companion(Companion::Terminal(next)));
        }
    }

    pub(super) fn close_companion(&mut self, app: &App, companion: Companion) {
        self.close_companions(app, [companion]);
    }

    /// As [`Screen::open_companions`], laid out and drawn once all are gone, with the user back on the page.
    fn close_companions(&mut self, app: &App, companions: impl IntoIterator<Item = Companion>) {
        for companion in companions {
            self.take_away(app, companion);
        }
        self.reveal(app);
    }

    /// Gone as closing it takes it, the keys it had going to the pane beside it, and nothing over the page touched.
    pub(super) fn take_away(&mut self, app: &App, companion: Companion) {
        let (middle, height) = self.panes_room(app);
        if !self.panes.current.close(companion, middle, height) {
            return;
        }
        self.reset_arrangement();
        self.release_replaced(app, companion);
    }

    fn release_replaced(&mut self, app: &App, companion: Companion) {
        let unused = matches!(companion, Companion::Child(id) if self.unused_side_chat(id));
        self.release_companion(app, companion);
        if let Companion::Child(id) = companion
            && unused
        {
            self.ask_to_delete(id);
        }
    }

    /// The thread `id` is a side chat beside, as its summary or its copy here says.
    pub(super) fn side_chat_parent(&self, id: ThreadAt) -> Option<ThreadAt> {
        let list = self.list.read();
        let listed = list.threads.get(&id).filter(|summary| summary.side_chat).and_then(|summary| summary.parent);
        let held = || self.daemons.thread(id).and_then(|thread| thread.side_chat_of());
        listed.or_else(held).map(|parent| ThreadAt::new(id.machine, parent))
    }

    /// Yes while neither the list nor a copy of the thread has come, as they have not as the interface starts, so that
    /// a pane remembered then is not lost before it can be told.
    fn may_be_side_chat_of(&self, id: ThreadAt, parent: ThreadAt) -> bool {
        let known = self.list.read().threads.contains_key(&id) || self.daemons.thread(id).is_some();
        !known || self.side_chat_parent(id) == Some(parent)
    }

    pub(super) fn is_side_chat_pane(&self, id: ThreadAt) -> bool {
        self.companions.children().get(&id).is_some_and(ChildPane::is_side_chat)
    }

    /// Of a side chat, whose deletion the list neither asked for nor tells of.
    fn ask_to_delete(&mut self, id: ThreadAt) -> bool {
        let asked = self.up(id.machine).then(|| self.daemons.delete_thread(id, false).ok()).flatten();
        let Some(ticket) = asked else { return false };
        self.asked.expect(ticket, PendingRequest::Delete(id.id));
        true
    }

    pub(super) fn side_chat_deleted(&mut self, app: &App, id: ThreadAt, response: Response) {
        match response {
            Response::Thread(ThreadResponse::Deleted(not_removed)) => {
                if let Some(started_by) = self.list.deleted(app, id, not_removed.as_deref()) {
                    self.forget(started_by);
                }
                self.list_changed(app);
            }
            Response::Refused(reason) => self.refused(app, id.machine, PendingRequest::Delete(id.id), &reason),
            _ => {}
        }
    }

    fn unused_side_chat(&self, id: ThreadAt) -> bool {
        self.companions.children().get(&id).is_some_and(|pane| pane.unused(&self.model()))
    }

    fn release_companion(&mut self, app: &App, companion: Companion) {
        self.with_panes(app, |companions, around| companions.release(companion, around));
    }

    /// The panes the thread shown had when it last showed, but for what is known to be gone: a child its task no longer
    /// names or the list no longer has, and a terminal whose daemon says its shell has ended, which only the user starts
    /// again.
    fn remembered_panes(&self) -> Panes {
        let PageContents::Thread(conversation) = &*self.page.shown else { return Panes::default() };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let Some(kept) = thread.started_by.and_then(|started_by| self.interface.panes(started_by)) else {
            return Panes::default();
        };
        let (children, reachable) = (self.children(), self.reachable());
        let here = ThreadAt::new(self.on, thread.id);
        kept.map(|companion| match companion {
            Companion::Terminal(number) if reachable && !thread.terminals.contains(&number) => None,
            companion => companion.map_child(|beside| {
                let id = match beside {
                    StoredChild::Task(task) => children.of(thread.tasks.iter().find(|named| named.id == task)?)?,
                    StoredChild::SideChat { side_chat } => ThreadAt::new(here.machine, ThreadId(side_chat)),
                };
                let list = self.list.read();
                let listed = !list.listed.contains(&id.machine) || list.threads.contains_key(&id);
                let beside = matches!(beside, StoredChild::Task(_)) || self.may_be_side_chat_of(id, here);
                (listed && beside).then_some(id)
            }),
        })
    }

    pub(super) fn restore_panes(&mut self, app: &App) {
        self.panes.current = self.remembered_panes();
        // So that each companion engaged has its room.
        self.frame(app);
        for companion in self.panes.companions() {
            self.engage(app, companion);
        }
    }

    pub(super) fn keep_panes(&mut self) {
        let PageContents::Thread(conversation) = &*self.page.shown else { return };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let Some(started_by) = thread.started_by else { return };
        let (children, here) = (self.children(), ThreadAt::new(self.on, thread.id));
        let kept = self.panes.map(|companion| {
            companion.map_child(|id| match thread.tasks.iter().find(|task| children.of(task) == Some(id)) {
                Some(task) => Some(StoredChild::Task(task.id)),
                None => self.may_be_side_chat_of(id, here).then_some(StoredChild::SideChat { side_chat: id.id.0 }),
            })
        });
        let kept = kept.has_companions().then_some(kept);
        drop(thread);
        drop(conversation);
        if self.controls.drag.is_none() {
            self.interface.keep_panes(started_by, kept.as_ref());
        }
    }

    pub(super) fn reconnect_panes(&mut self, app: &App, machine: Machine) {
        let children = self.companions.children().keys();
        let unopened = children.filter(|id| id.machine == machine && self.child(**id).is_none());
        for id in unopened.copied().collect::<Vec<_>>() {
            self.open_child(app, id);
        }
        if self.on == machine {
            self.with_panes(app, |companions, around| companions.reconnected(app, around));
        }
    }

    /// A thread followed when the link dropped, followed again on the new connection.
    pub(super) fn reopened(&mut self, app: &App, id: ThreadAt) {
        let Some(running) = self.daemons.thread(id).map(|thread| thread.terminals.clone()) else { return };
        if self.conversation_of(id).is_none() {
            self.show_child(app, id);
        }
        if let Some(conversation) = self.conversation_of(id) {
            conversation.borrow_mut().set_reachable(app, true);
            self.with_panes(app, |companions, around| companions.follow_again(id, around));
        }
        // A terminal pane kept while the link was down that never opened is gone with its shell, as one
        // restored then would have been.
        if self.shown_id() == Some(id) {
            let pages = self.companions.terminals().iter();
            let unopened = pages.filter(|(_, page)| page.thread() != Some(id.id)).map(|(number, _)| *number);
            let gone: Vec<TerminalNumber> = unopened.filter(|number| !running.contains(number)).collect();
            let (middle, height) = self.panes_room(app);
            for number in gone {
                if self.panes.current.close(Companion::Terminal(number), middle, height) {
                    self.reset_arrangement();
                    self.release_companion(app, Companion::Terminal(number));
                }
            }
        }
        self.redraw(app);
    }

    /// `None` until its pane has the copy of its thread.
    pub(super) fn child(&self, id: ThreadAt) -> Option<&Rc<RefCell<Conversation>>> {
        self.companions.children().get(&id).and_then(ChildPane::conversation)
    }

    /// Those of the children's panes that have their thread.
    pub(super) fn children_shown(&self) -> impl Iterator<Item = (ThreadAt, &Rc<RefCell<Conversation>>)> {
        self.companions.conversations()
    }

    fn listen_to_side_chat(&self, id: ThreadAt) {
        let Some(pane) = self.companions.children().get(&id) else { return };
        let this = self.this.clone();
        self.listen_for_paste(&pane.writing, Some(id));
        pane.writing.on_change(move |cx, _| {
            if let Some(screen) = this.upgrade()
                && let Ok(mut screen) = screen.try_borrow_mut()
            {
                let Some(typed) = screen.companions.children().get(&id).map(|pane| pane.writing.text()) else { return };
                screen.daemons.type_into(DraftOf::Thread(id), typed);
                screen.marks.pane(cx.app(), Companion::Child(id));
            }
        });
    }

    fn open_child(&mut self, app: &App, id: ThreadAt) {
        if self.daemons.thread(id).is_some() {
            self.show_child(app, id);
        } else if !self.open_thread(id) {
            self.unopened(app, id, "the daemon cannot be reached");
        }
    }

    /// A child's pane opened before the copy of its thread was held shows it once it is, and only then: its
    /// conversation then draws what moves of the copy itself.
    pub(super) fn show_children(&mut self, app: &App) {
        let children = self.companions.children().keys();
        let held: Vec<ThreadAt> =
            children.filter(|id| self.child(**id).is_none() && self.daemons.copy(**id).is_some()).copied().collect();
        for id in held {
            self.show_child(app, id);
        }
    }

    pub(super) fn show_child(&mut self, app: &App, id: ThreadAt) {
        let reachable = self.up(id.machine) && self.daemons.follows(id);
        let has_keys = self.stack().companion() == Some(Companion::Child(id));
        let Some(thread) = self.daemons.copy(id) else { return };
        let side_chat = thread.read().side_chat_of().is_some();
        let takes = side_chat && self.companions.children().get(&id).is_some_and(|pane| !pane.is_side_chat());
        // As the page's box takes the draft of the thread it shows.
        let draft = takes.then(|| {
            if self.daemons.take_up_edit(id) == Some(EditTakenUp::InBox) {
                self.note("The message being edited no longer waits. The edit is in the box.".to_owned());
            }
            (self.daemons.unsent().draft(DraftOf::Thread(id)).shown(), self.page.message_box.take_notes(id))
        });
        let Some(pane) = self.companions.child_mut(id) else { return };
        if let Some((text, notes)) = draft {
            pane.take_messages(SIDE_CHAT_PLACEHOLDER);
            pane.writing.set_text(text);
            if has_keys {
                app.blur();
                pane.writing.focus();
            }
            for note in notes {
                if !self.page.notes.contains(&note) {
                    self.page.notes.push(note);
                }
            }
        }
        match pane.conversation() {
            Some(conversation) => {
                let mut conversation = conversation.borrow_mut();
                conversation.show(app, thread.clone());
                conversation.set_reachable(app, reachable);
            }
            None => {
                let children = ChildLocator::new(id.machine, self.machines.clone(), self.daemons.models().clone());
                let (now, clipboard) = (self.now.clone(), self.clipboard.clone());
                let shown = Conversation::new(
                    app,
                    pane.lane(),
                    thread.clone(),
                    reachable,
                    children,
                    id.machine,
                    self.answers.clone(),
                    &self.clicks,
                    now,
                    clipboard,
                    self.visibility.chosen(),
                );
                pane.show(shown);
            }
        }
        self.tell_showing(app);
        self.find_waiting(app);
        self.marks.page(app);
        self.marks.pane(app, Companion::Child(id));
    }

    pub(super) fn unopened(&mut self, app: &App, id: ThreadAt, reason: &str) {
        if let Some(pane) = self.companions.child_mut(id) {
            pane.unopened(format!("Cannot open it: {}", shown_reason(app, reason)));
            self.marks.pane(app, Companion::Child(id));
        }
    }

    /// After the views, the terminals that run hidden, the thread's pull requests in the order linked, then its children
    /// newest first, as the agents dialog lists them. The pull request T3 Code's panel would open takes its letter.
    fn offers(&self, app: &App) -> Vec<Offer> {
        let views = [
            (Companion::Changes, Command::Changes, "Changes", "c"),
            (Companion::Terminal(self.next_terminal()), Command::Terminal, "New terminal", "t"),
        ];
        let views = views.into_iter().filter(|(_, command, ..)| self.works(app, *command));
        let views = views.map(|(companion, _, name, letter)| Offer {
            companion,
            name: name.to_owned(),
            aside: Aside::Letter(letter),
        });
        let mut others: Vec<Offer> = Vec::new();
        if let PageContents::Thread(conversation) = &*self.page.shown {
            let conversation = conversation.borrow();
            let thread = conversation.thread();
            if self.works(app, Command::Terminal) {
                for &number in &thread.terminals {
                    let companion = Companion::Terminal(number);
                    let name = format!(
                        "Terminal {} · {} · {}",
                        number.0,
                        one_line(app, &self.machines.name(self.on)),
                        one_line(app, &thread.folder)
                    );
                    others.push(Offer { companion, name, aside: Aside::Kind("running") });
                }
            }
            let current = thread.current_pull_request().map(PullRequestId::of);
            for link in thread.shown_pull_requests() {
                let title = link.snapshot.as_ref().map(|snapshot| one_line(app, &snapshot.title)).unwrap_or_default();
                let name = if title.is_empty() {
                    format!("Pull request #{}", link.number)
                } else {
                    format!("#{} {title}", link.number)
                };
                let id = PullRequestId::of(link);
                let aside = if current == Some(id) { Aside::Letter("p") } else { Aside::Kind("pull request") };
                others.push(Offer { companion: Companion::PullRequest(id), name, aside });
            }
            let reached = self.children();
            for task in thread.tasks.iter().rev() {
                let Some(id) = reached.of(task) else { continue };
                if !others.iter().any(|child| child.companion == Companion::Child(id)) {
                    let (companion, name) = (Companion::Child(id), task.title.clone());
                    others.push(Offer { companion, name, aside: Aside::Kind("agent") });
                }
            }
            for (id, summary) in self.list.read().side_chats(ThreadAt::new(self.on, thread.id)) {
                let (companion, name) = (Companion::Child(id), one_line(app, &summary.title));
                others.push(Offer { companion, name, aside: Aside::Kind("side chat") });
            }
        }
        views.chain(others).filter(|offer| !self.panes.shows(offer.companion)).collect()
    }

    fn offer_files(&self, app: &App, offers: &mut Vec<Offer>) {
        let PageContents::Thread(conversation) = &*self.page.shown else { return };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let mut seen = std::collections::HashSet::new();
        for link in conversation.reply_links().into_iter().rev() {
            let Target::File { path, .. } = link.target else { continue };
            let id = FileId::of(&path);
            let companion = Companion::File(id);
            if seen.insert(id) && !self.panes.shows(companion) {
                let name = one_line(app, links::within(&thread.folder, &path));
                offers.push(Offer { companion, name, aside: Aside::Kind("file") });
            }
        }
    }

    pub(super) fn place_companions(&self, height: u16) {
        for companion in self.companions.every() {
            let (view, room) = self.companion_view(companion);
            match self.laid.area(Pane::Companion(companion)) {
                Some(Area { x, y, width, height }) => {
                    room.set(width, height);
                    view.position(Edge::Left, x).position(Edge::Top, y).size(width, height).visible(true);
                }
                None => {
                    room.set(0, room.height());
                    view.visible(false);
                }
            }
        }
        let rules = frame::rules(&self.laid.panes, self.columns.middle, height);
        self.rules.size(self.columns.middle, height).visible(!self.laid.alone).set_text(rules);
        self.panes.clear_refusal();
    }

    fn companion_view(&self, companion: Companion) -> (&View, &Room) {
        let pane = self.companions.get(companion).expect("a pane is kept while it is open");
        (pane.view(), pane.room())
    }

    pub(super) fn draw_terminals(&mut self, app: &App) {
        if !self.companions.terminals().is_empty() {
            let drawing = self.drawing(app);
            self.lend_panes(app, |companions, around| companions.draw_terminals(app, around, &drawing));
        }
    }

    pub(super) fn draw_companions(&mut self, app: &App) {
        let shown = self.panes.companions();
        if shown.is_empty() {
            return;
        }
        let drawing = self.drawing(app);
        self.lend_panes(app, |companions, around| {
            for companion in shown {
                companions.lend(companion, around, |pane, around| {
                    pane.placed(around);
                    pane.draw(app, &around.model(), &drawing);
                });
            }
        });
    }

    pub(super) fn draw_companion(&mut self, app: &App, companion: Companion) {
        let drawing = self.drawing(app);
        self.lend_panes(app, |companions, around| {
            companions.lend(companion, around, |pane, around| pane.draw(app, &around.model(), &drawing));
        });
    }

    /// Lends the panes, with what each reaches of the screen around them, carries out what each asked, and marks each
    /// pane lent to be drawn again.
    pub(super) fn with_panes<R>(
        &mut self,
        app: &App,
        lent: impl FnOnce(&mut Companions, &mut companions::PaneSurroundings) -> R,
    ) -> R {
        let (made, lent) = self.lend_panes(app, lent);
        for by in lent {
            self.marks.pane(app, by.companion);
        }
        made
    }

    /// As [`Screen::with_panes`], to draw them, and so with nothing marked: what the panes were lent, then each pane lent.
    fn lend_panes<R>(
        &mut self,
        app: &App,
        lent: impl FnOnce(&mut Companions, &mut companions::PaneSurroundings) -> R,
    ) -> (R, Vec<companions::Opened>) {
        let keys_in = self.stack().companion();
        let mut around = companions::PaneSurroundings::new(
            self.on,
            &self.page.shown,
            &mut self.daemons,
            &self.list,
            keys_in,
            &*self.now,
        );
        let made = lent(&mut self.companions, &mut around);
        let lent = around.done();
        let panes = lent.iter().map(|(by, _)| *by).collect();
        for (by, asks) in lent {
            self.carry_out(app, &Instance::Pane(by), asks);
        }
        (made, panes)
    }

    /// Which commands work, for the keys the panes' bars name, what the launcher offers where it shows, and how the
    /// list names each child's pane.
    fn drawing(&self, app: &App) -> PaneDrawFacts {
        // A pane names only keys that reach it, and only a command that can take a key in a pane can take one of those.
        let takes = keys::COMMANDS.iter().filter(|entry| takes_keys_in_panes(entry));
        let works = takes.map(|entry| entry.command).filter(|command| self.works(app, *command));
        PaneDrawFacts {
            review: self.action_key(app, Command::Review).map(|key| Hint {
                key: key.into(),
                command: Some(Command::Review),
                ..Hint::own("", "review")
            }),
            keys: self.keys.clone(),
            works: works.collect(),
            offers: if self.panes.vacant().is_some() { self.offers(app) } else { Vec::new() },
            terminals: self.companions.terminals().len(),
            readable: self.interface.keeps_readable(),
            named: self.companions.children().iter().map(|(id, pane)| (*id, pane.named(&self.list, self.on))).collect(),
        }
    }
}
