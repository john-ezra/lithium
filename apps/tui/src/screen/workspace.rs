//! A layout can be undone while its views still exist. Leaving the page releases the views on their own machine.
//! Only an explicit close or replacement can discard an unused side chat.

use super::*;
use crate::companions::{self, PaneDrawFacts};
use crate::launcher::Offer;
use crate::theme::toned;
use lithium_client::beside;
use lithium_client::data::TerminalNumber;
use lithium_client::palette::Tone;
use lithium_client::panes::menu::Action;
use lithium_client::panes::{Adjustment, Arrangement, Axis, NoRoom, Panes, kept, menu, offers};

pub(super) struct Layout {
    pub(super) current: Arrangement,
    /// What is said of the key just pressed, over the pane that has the keys, until the next key or click.
    remark: View,
    remark_text: Text,
}

// Let focus and drawing inspect the tree. Every change to it goes through this module.
impl std::ops::Deref for Layout {
    type Target = Arrangement;

    fn deref(&self) -> &Arrangement {
        &self.current
    }
}

impl Layout {
    pub(super) fn new(app: &App, main: &View) -> Self {
        let remark_text = Text::new(app, "").wrap(WrapMode::None);
        let remark = View::new(app).absolute().z_index(1).padding_x(1).child(&remark_text).visible(false);
        main.add(&remark);
        Self { current: Arrangement::default(), remark, remark_text }
    }

    pub(super) fn clear_remark(&self) {
        self.remark.visible(false);
    }
}

impl Screen {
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

    /// Whether the thread shown has views to show beside it, whatever has the keys.
    pub(super) fn has_views(&self) -> bool {
        self.reachable() && matches!(*self.page.shown, PageContents::Thread(_))
    }

    pub(super) fn has_changes(&self) -> bool {
        self.has_views() && !self.alone()
    }

    pub(super) fn pane_works(&self, app: &App, command: Command) -> bool {
        let (middle, height) = self.panes_room(app);
        let standing = panes::Standing {
            stack: self.stack(),
            panes: &self.panes,
            views: self.has_views(),
            changes: self.has_changes(),
            pull_request: self.current_pull_request().is_some(),
            fits: layout::fits(self.panes.tree(), frame::space(middle, height)),
            reachable: self.reachable(),
        };
        panes::works(command, &standing)
    }

    pub(super) fn run_pane(&mut self, app: &App, command: Command, had_keys: Option<Companion>) {
        match command {
            Command::NextPane | Command::PreviousPane => self.step_pane(app, command == Command::PreviousPane),
            Command::ZoomPane => self.zoom_pane(app),
            Command::ChoosePane => self.choose_contents(app),
            Command::SplitLeft => self.split(app, PaneDirection::Left),
            Command::SplitUp => self.split(app, PaneDirection::Up),
            Command::SplitRight => self.split(app, PaneDirection::Right),
            Command::SplitDown => self.split(app, PaneDirection::Down),
            Command::ClosePane => match self.stack().companion() {
                // A terminal's pane ends its shell as it closes, which its view asks about first.
                Some(pane @ Companion::Terminal(_)) => {
                    if let Some(instance) = self.companions.opened(pane).map(Instance::Pane) {
                        self.act_in(app, &instance, |terminal, cx| terminal.run(app, command, cx));
                    }
                }
                Some(companion) => self.close_companion(app, companion),
                None => {}
            },
            Command::ResizePane(toward) => self.resize_pane(app, toward),
            Command::MovePane(toward) => self.pane_action(app, Action::Arrange(Adjustment::Edge(toward))),
            Command::SwapPane => self.pane_action(app, Action::Swap),
            Command::RotateSplit => self.pane_action(app, Action::Arrange(Adjustment::Rotate)),
            Command::EqualizePanes => self.pane_action(app, Action::Arrange(Adjustment::Equalize)),
            Command::UndoArrangement => self.pane_action(app, Action::Undo),
            Command::OpenIn => self.pane_action(app, Action::Choose),
            Command::Resize => self.pane_action(app, Action::Resize),
            Command::HidePane => {
                if let Some(terminal) = self.stack().companion() {
                    self.pane_action(app, Action::Hide(terminal));
                }
            }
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
        self.panes.current.forget_undo();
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
        if self.panes.current.resize(toward, menu::RESIZE_STEP, frame::space(width, height)) {
            self.reveal(app);
        }
    }

    pub(super) fn arrange_panes(&mut self, app: &App, change: Adjustment) {
        let (w, h) = self.panes_room(app);
        let proposed = self.panes.propose(change, frame::space(w, h));
        let room = frame::space(self.share_for(app, proposed.panes(), false).middle, h);
        if self.panes.current.adopt(proposed, room).is_err() {
            return self.remark(app, NoRoom::SAID.to_owned());
        }
        self.reveal(app);
    }

    pub(super) fn chooser_offers(&self, app: &App) -> Vec<Offer> {
        let mut offers = self.offers(app);
        self.offer_files(app, &mut offers);
        offers
    }

    pub(super) fn restore_layout(&mut self, app: &App) {
        let now = self.panes.companions();
        if self.panes.current.undo() {
            let was = self.panes.companions();
            for c in now.iter().filter(|c| !was.contains(c)) {
                self.release_companion(app, *c);
            }
            for c in was.iter().filter(|c| !now.contains(c)) {
                self.engage(app, *c);
            }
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
                return self.remark(app, "Could not close this terminal.".to_owned());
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
        let spare = self.share(app, false).details;
        let refused = match self.panes.current.split(toward, frame::space(middle, height), spare) {
            Ok(empty) => {
                self.engage(app, empty);
                return self.reveal(app);
            }
            Err(Axis::Across) => format!("Split needs {} columns.", 2 * frame::COMPANION_LEAST + frame::RULE),
            Err(Axis::Down) => format!("Split needs {} rows.", 2 * frame::COMPANION_ROWS + frame::RULE),
        };
        self.remark(app, refused);
    }

    /// Says of the key just pressed why it did nothing, or what it did where nothing else shows it, where the user is
    /// and until the next key or click: in the projects list while it has the keys and asks nothing, and else over the
    /// pane that has them. What the user has to deal with later is a note on the page instead, as [`Screen::note`]
    /// leaves it.
    pub(super) fn remark(&mut self, app: &App, remark: impl Into<Note>) {
        let Note { said, tone } = remark.into();
        if self.stack().place() == CommandPlace::List && !self.list.asks_the_user() {
            match tone {
                Tone::Error => self.list.tell(said),
                _ => self.list.say(said),
            }
            return self.marks.list(app);
        }
        let Some(Area { x, y, width, height }) = self.laid.area(self.panes.keys()) else { return };
        let theme = app.theme();
        let lines = wrapped(app, &said, usize::from(width.saturating_sub(2)));
        let rows = u16::try_from(lines.len()).unwrap_or(height).min(height);
        self.panes.remark_text.fg(toned(&theme, tone)).set_text(lines.join("\n"));
        let remark = self.panes.remark.position(Edge::Left, x).position(Edge::Top, y);
        remark.width(width).height(rows).bg(theme.surface).visible(true);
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

    /// Shows every terminal the thread has, or else starts its first.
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

    /// They run on while hidden.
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

    fn next_terminal(&self) -> TerminalNumber {
        let running = match &*self.page.shown {
            PageContents::Thread(conversation) => conversation.borrow().thread().terminals.clone(),
            PageContents::New(_) => Vec::new(),
        };
        let open = self.companions.terminals().keys().copied();
        panes::new_terminal(running.into_iter().chain(open))
    }

    /// It opens beside the thread, or is given the keys where it shows.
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

    /// It opens in a pane of its own beside the thread, or is given the keys where it shows, at the line asked for.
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
            if let Some(replaced) = self.panes.current.open(companion, frame::space(middle, height)) {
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
            self.open_child(app, id);
        }
    }

    /// A pane closing itself hands its keys on: a terminal to the terminal after it among those open, or else to the
    /// one before, and any other to the pane beside it.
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
        if !self.panes.current.close(companion, frame::space(middle, height)) {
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
        kept::side_chat_parent(id, &self.list.read(), self.daemons.thread(id).as_deref())
    }

    fn may_be_side_chat_of(&self, id: ThreadAt, parent: ThreadAt) -> bool {
        kept::may_be_side_chat_of(id, parent, &self.list.read(), self.daemons.thread(id).as_deref())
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
        if let Companion::Child(id) = companion {
            self.end_side_chat(id);
        }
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
        let (children, here) = (self.children(), ThreadAt::new(self.on, thread.id));
        let listed = |id| kept::listed(id, &self.list.read());
        let side_chat = |id| self.may_be_side_chat_of(id, here);
        kept::remembered(&kept, &thread, here, self.reachable(), |task| children.of(task), listed, side_chat)
    }

    pub(super) fn restore_panes(&mut self, app: &App) {
        let remembered = self.remembered_panes();
        self.panes.current.restore(remembered);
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
        let kept =
            kept::to_keep(&self.panes, &thread, |task| children.of(task), |id| self.may_be_side_chat_of(id, here));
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
                if self.panes.current.close(Companion::Terminal(number), frame::space(middle, height)) {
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

    fn open_child(&mut self, app: &App, id: ThreadAt) {
        if self.daemons.thread(id).is_some() {
            self.show_child(app, id);
        } else if !self.open_thread(id) {
            self.unopened(app, id, beside::UNREACHED);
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
        let Some(thread) = self.daemons.copy(id) else { return };
        let had_page = self.companions.side_chat(id).is_some();
        let Some(pane) = self.companions.child_mut(id) else { return };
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
                pane.show(app, shown);
            }
        }
        if !had_page && self.companions.side_chat(id).is_some() {
            self.begin_side_chat(app, id);
        }
        self.tell_showing(app);
        self.find_waiting(app);
        self.marks.page(app);
        self.marks.pane(app, Companion::Child(id));
    }

    pub(super) fn unopened(&mut self, app: &App, id: ThreadAt, reason: &str) {
        if let Some(pane) = self.companions.child_mut(id) {
            pane.unopened(app, beside::not_opened(&shown_reason(app, reason)));
            self.marks.pane(app, Companion::Child(id));
        }
    }

    fn offers(&self, app: &App) -> Vec<Offer> {
        let PageContents::Thread(conversation) = &*self.page.shown else { return Vec::new() };
        let conversation = conversation.borrow();
        let thread = conversation.thread();
        let (reached, list, machine) = (self.children(), self.list.read(), self.machines.name(self.on));
        let side_chats = list.side_chats(ThreadAt::new(self.on, thread.id));
        offers::offers(&offers::Offering {
            thread: &thread,
            panes: &self.panes,
            changes: self.works(app, Command::Changes),
            terminals: self.works(app, Command::Terminal),
            next_terminal: self.next_terminal(),
            machine: &machine,
            child_of: &|task| reached.of(task),
            side_chats: side_chats.iter().map(|(id, summary)| (*id, summary.title.as_str())).collect(),
            line: &|text| one_line(app, text),
        })
    }

    fn offer_files(&self, app: &App, offers: &mut Vec<Offer>) {
        let PageContents::Thread(conversation) = &*self.page.shown else { return };
        let conversation = conversation.borrow();
        let named = conversation.reply_links().into_iter().filter_map(|link| match link.target {
            Target::File { path, .. } => Some(path),
            _ => None,
        });
        let folder = &conversation.thread().folder;
        offers.extend(offers::files(named.collect(), folder, &self.panes, &|text| one_line(app, text)));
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
        self.panes.clear_remark();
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
    pub(super) fn lend_panes<R>(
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
        let takes = keys::COMMANDS.iter().filter(|entry| keys::takes_keys_in_panes(entry));
        let works = takes.map(|entry| entry.command).filter(|command| self.works(app, *command));
        PaneDrawFacts {
            keys: self.keys.clone(),
            works: works.collect(),
            offers: if self.panes.vacant().is_some() { self.offers(app) } else { Vec::new() },
            terminals: self.companions.terminals().len(),
            readable: self.interface.keeps_readable(),
            named: self.companions.children().iter().map(|(id, pane)| (*id, pane.named(&self.list, self.on))).collect(),
            side_chats: (self.companions.side_chats())
                .map(|(id, _)| (id, self.page_facts(app, Chat::Side(id))))
                .collect(),
        }
    }
}
