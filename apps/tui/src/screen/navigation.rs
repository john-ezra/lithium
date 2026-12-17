//! History advances when a page arrives. An open can be overtaken by another choice, or still supply a child pane.
use super::*;

/// The page going on, behind the list, to this thread or, for `None`, a new thread. The list keeps the keys.
#[derive(PartialEq, Eq)]
struct Onward(Option<ThreadAt>);

#[derive(Default)]
pub(super) struct Navigation {
    history: History,
    reading: HashMap<SendId, f64>,
    wanted: Option<ThreadAt>,
    /// A side chat asked for while its thread was not shown, which opens beside that thread once it shows.
    side_chat_wanted: Option<ThreadAt>,
    find_after: Option<(ThreadAt, String, ItemId)>,
    onward: Option<Onward>,
}

impl Navigation {
    pub(super) fn cancel_open(&mut self) {
        self.wanted = None;
    }

    pub(super) fn prune(&mut self, machine: Machine) {
        self.wanted.take_if(|id| id.machine == machine);
        self.find_after.take_if(|(id, ..)| id.machine == machine);
        self.history.prune(machine);
    }
}

#[derive(Default)]
struct History {
    pages: Vec<ThreadAt>,
    at: usize,
    stepping: Option<usize>,
}

impl History {
    fn destination(&self, shown: Option<ThreadAt>, back: bool) -> Option<ThreadAt> {
        self.step(shown, back).map(|i| self.pages[i])
    }

    fn begin(&mut self, shown: Option<ThreadAt>, back: bool) -> Option<ThreadAt> {
        let to = self.step(shown, back)?;
        self.stepping = Some(to);
        Some(self.pages[to])
    }

    /// A new thread's page is not in the history; back from it goes to the thread it came from.
    fn step(&self, shown: Option<ThreadAt>, back: bool) -> Option<usize> {
        let at = self.at;
        let on = shown.is_some_and(|shown| self.pages.get(at) == Some(&shown));
        match (back, on) {
            (true, true) => at.checked_sub(1),
            (true, false) => (at < self.pages.len()).then_some(at),
            (false, true) => (at + 1 < self.pages.len()).then_some(at + 1),
            (false, false) => None,
        }
    }

    fn arrived(&mut self, shown: Option<ThreadAt>) {
        let Some(shown) = shown else {
            self.pages.truncate(self.at + 1);
            return;
        };
        if let Some(to) = self.stepping.take()
            && self.pages.get(to) == Some(&shown)
        {
            self.at = to;
            return;
        }
        if self.pages.get(self.at) == Some(&shown) {
            return;
        }
        self.pages.truncate(self.at + 1);
        self.pages.push(shown);
        self.at = self.pages.len() - 1;
    }

    fn prune(&mut self, machine: Machine) {
        let kept_through = self.pages.iter().take(self.at + 1).filter(|id| id.machine != machine).count();
        self.pages.retain(|id| id.machine != machine);
        (self.at, self.stepping) = (kept_through.saturating_sub(1), None);
    }
}

impl Screen {
    pub(super) fn step(&mut self, app: &App, back: bool) {
        if let Some(id) = self.navigation.history.begin(self.shown_id(), back) {
            self.open(app, id);
        }
    }

    pub(super) fn can_jump(&self, row: u8) -> bool {
        self.list.has_nth_thread(row, self.jumps_from())
    }

    pub(super) fn arrived(&mut self, app: &App) {
        self.navigation.history.arrived(self.shown_id());
        if let PageContents::Thread(conversation) = &*self.page.shown {
            let conversation = conversation.borrow();
            if let Some(top) = conversation.thread().started_by.and_then(|id| self.navigation.reading.get(&id)) {
                conversation.resume_reading(*top);
            }
        }
        self.restore_panes(app);
    }

    pub(super) fn open_found(&mut self, app: &App, thread: ThreadAt, find: Option<(String, ItemId)>) {
        self.navigation.find_after = find.map(|(query, item)| (thread, query, item));
        self.open(app, thread);
        self.find_waiting(app);
    }

    pub(super) fn open_refused(&mut self, app: &App, id: ThreadAt, reason: &str) {
        self.unopened(app, id, reason);
        if self.navigation.wanted == Some(id) {
            self.navigation.cancel_open();
            self.refuse_open(app, reason);
        }
    }

    pub(super) fn destination(&self, command: Command) -> Option<Spot> {
        match command {
            Command::NextProject | Command::PreviousProject => {
                self.list.adjacent_project(self.current_group(), command == Command::PreviousProject).map(Spot::Project)
            }
            Command::NextThread | Command::PreviousThread => {
                let threads = self.list.project_threads(self.current_group()?);
                let index = threads.iter().position(|(id, _)| Some(*id) == self.shown_id());
                let next = crate::list::cycle(threads.len(), index, command == Command::PreviousThread)?;
                Some(Spot::Thread(threads[next].0))
            }
            Command::Back | Command::Forward => {
                self.navigation.history.destination(self.shown_id(), command == Command::Back).map(Spot::Thread)
            }
            Command::Jump(row) => Spot::jump(&self.jump_rows(), row),
            _ => None,
        }
    }

    pub(super) fn jump_rows(&self) -> Vec<Spot> {
        self.list.jump_rows(self.jumps_from())
    }

    /// The row a thread is jumped to by counts from: the list's, where it has the keys, and else the page's.
    fn jumps_from(&self) -> Option<ThreadAt> {
        if self.stack().place() == CommandPlace::List { self.list.here() } else { self.shown_id() }
    }

    fn current_group(&self) -> Option<GroupKey> {
        self.list.key_of(self.here().2.or_else(|| self.new_project())?)
    }

    pub(super) fn resume_project(&mut self, app: &App, project: GroupKey) {
        let threads = self.list.project_threads(project);
        // Two machines may have listed their threads before the repository identity grouped them.
        let remembered = self.interface.last_threads();
        let last = remembered.iter().rev().find_map(|id| threads.iter().find(|(_, start)| *start == Some(*id)));
        if let Some((id, _)) = last.or_else(|| threads.first()) {
            self.open(app, *id);
        } else {
            match self.list.start_in_group(project, self.on, &self.daemons.avoided()) {
                Ok((machine, folder)) => self.new_with(app, machine, folder, None),
                Err(reason) => self.refuse_open(app, reason),
            }
        }
    }

    /// As T3 Code's does, for a thread settled or archived while it shows.
    pub(super) fn go_on(&mut self, app: &App, left: ThreadAt, next: Option<ThreadAt>) {
        if self.shown_id() != Some(left) {
            return;
        }
        if self.stack().keys() == Layer::Column(Column::Threads) {
            self.navigation.onward = Some(Onward(next));
        }
        match next {
            Some(next) => self.open(app, next),
            None => self.new_in_project(app),
        }
    }

    pub(super) fn open_draft(&mut self, app: &App, id: DraftId) {
        let Some(leave) = self.page.shown.leave() else { return };
        let Some(Parked { machine, new, input }) = self.list.take_draft(id) else {
            return self.reveal(app);
        };
        self.leave_for(app, leave, machine, Showing::New(Box::new(Arc::unwrap_or_clone(new))));
        self.daemons.replace_new_draft(input);
        self.explicit_draft = true;
        self.show_page_draft(app);
        self.marks.page(app);
    }

    pub(super) fn new_with(&mut self, app: &App, machine: Machine, folder: String, text: Option<String>) {
        if self.starting() {
            return;
        }
        let (machine, folder) = match text {
            None => self.list.preferred(machine, &folder).unwrap_or((machine, folder)),
            Some(_) => (machine, folder),
        };
        self.offered_checkout = None;
        if self.on == machine
            && self.new_shown().is_some_and(|new| new.handoff.is_none() && new.folder == folder)
            && self.daemons.unsent().draft(DraftOf::New).is_empty()
        {
            self.explicit_draft = true;
            self.reveal(app);
        } else if let Some(id) = self.list.empty_in(machine, &folder) {
            self.open_draft(app, id);
        } else {
            let (_, agent, _) = self.here();
            let new = self.new_from_here(machine, agent, folder);
            if !self.show_page(app, machine, Showing::New(Box::new(new))) {
                return;
            }
            self.explicit_draft = true;
        }
        if let Some(text) = text {
            self.daemons.type_into(DraftOf::New, text);
            self.show_page_draft(app);
            self.marks.page(app);
        }
    }

    /// A thread the connection does not follow yet is not asked to look, as the daemon may no longer have it; opening
    /// it looks for itself.
    pub(super) fn open(&mut self, app: &App, id: ThreadAt) {
        // A side chat lives inside its thread, as T3 Code opens one: its thread shows, with it beside.
        if let Some(parent) = self.side_chat_parent(id) {
            if self.shown_id() == Some(parent) {
                return self.open_beside(app, id);
            }
            self.navigation.side_chat_wanted = Some(id);
            return self.open(app, parent);
        }
        let on = id.machine;
        if self.daemons.thread(id).is_some() {
            if self.up(on) && self.daemons.follows(id) {
                _ = self.daemons.look_at_thread(id);
            }
            return match self.daemons.copy(id).filter(|_| self.shown_id() != Some(id)) {
                Some(thread) => self.show_thread(app, on, thread),
                None => self.reveal(app),
            };
        }
        match self.open_thread(id) {
            true => self.navigation.wanted = Some(id),
            false => self.refuse_open(app, "the daemon cannot be reached"),
        }
    }

    /// The copy of the thread opened is held by now.
    pub(super) fn opened(&mut self, app: &App, id: ThreadAt) {
        let Some(thread) = self.daemons.copy(id) else { return };
        match self.navigation.wanted == Some(id) {
            true => self.show_thread(app, id.machine, thread),
            false => self.show_child(app, id),
        }
    }

    /// Held, where the page cannot be left.
    pub(super) fn show_thread(&mut self, app: &App, machine: Machine, thread: ThreadCopy) {
        let id = ThreadAt::new(machine, thread.read().id);
        let Some(leave) = self.page.shown.leave() else {
            return self.show_child(app, id);
        };
        let reachable = self.daemons.follows(id);
        let page = self.thread_page(app, machine, thread, reachable);
        self.leave_for(app, leave, machine, page);
    }

    fn thread_page(&self, app: &App, machine: Machine, thread: ThreadCopy, reachable: bool) -> Showing {
        // A conversation of its own, so that a request of the thread before cannot pass for one of this thread's, nor
        // its answer keys act here early.
        Showing::Thread(Conversation::new(
            app,
            &self.page.lane,
            thread,
            reachable,
            self.children_on(machine),
            machine,
            self.answers.clone(),
            &self.clicks,
            self.now.clone(),
            self.clipboard.clone(),
            self.visibility.chosen(),
        ))
    }

    /// Whether the page was left for `shown`, which it is not while a new thread on it is starting.
    #[must_use = "what follows showing a page must not run where the page was not left"]
    pub(super) fn show_page(&mut self, app: &App, machine: Machine, shown: Showing) -> bool {
        let Some(leave) = self.page.shown.leave() else { return false };
        self.leave_for(app, leave, machine, shown);
        true
    }

    /// The new thread the page was starting is made, and its first message is sent.
    pub(super) fn started(&mut self, app: &App, id: ThreadAt) {
        let machine = id.machine;
        let Some(thread) = self.daemons.copy(id) else { return };
        let agent = thread.read().agent.clone();
        let Some(EndedStart { then_new, leave }) = self.page.shown.end_start() else { return self.show_child(app, id) };
        let folder = self.daemons.unsent().new_thread().folder.clone();
        let page = self.thread_page(app, machine, thread, true);
        self.replace_shown(app, leave, machine, page);
        self.reveal(app);
        if then_new {
            let new = self.new_from_here(machine, Some(agent), folder);
            if self.show_page(app, machine, Showing::New(Box::new(new))) {
                self.explicit_draft = true;
                self.note("Started in background.".to_owned());
            }
            self.marks.page(app);
        }
    }

    fn leave_for(&mut self, app: &App, leave: LeavePermit, machine: Machine, shown: Showing) {
        self.homing = false;
        let listed = self.stack().keys() == Layer::Column(Column::Threads);
        let left = self.shown_id();
        let showing = match &shown {
            Showing::Thread(conversation) => Some(ThreadAt::new(machine, conversation.borrow().thread().id)),
            Showing::New(_) => None,
        };
        let notes = std::mem::take(&mut self.page.notes);
        if let Some(left) = left {
            self.page.message_box.park_notes(left, notes);
        }
        if let Some(new) = self.new_shown() {
            let input = self.daemons.replace_new_draft(Arc::default());
            if !new.folder.is_empty() && (!input.is_empty() || (self.explicit_draft && new.handoff.is_none())) {
                self.list.park(Parked { machine: self.on, new, input });
            }
        }
        self.replace_shown(app, leave, machine, shown);
        let text = match showing {
            Some(id) => {
                self.page.notes = self.page.message_box.take_notes(id);
                self.take_up_edit(app, id);
                self.daemons.unsent().draft(DraftOf::Thread(id)).shown()
            }
            None => self.daemons.unsent().draft(DraftOf::New).text.clone(),
        };
        self.page.message_box.message.set_text(text);
        self.follow_menu(app, false);
        self.ask_head();
        self.reveal(app);
        if let Some(chat) = self.navigation.side_chat_wanted.take()
            && self.side_chat_parent(chat) == self.shown_id()
        {
            self.open_beside(app, chat);
        }
        self.find_waiting(app);
        let went_on = self.navigation.onward.take();
        if listed && went_on == Some(Onward(self.shown_id())) {
            self.cover_column(app, Column::Threads);
        }
    }

    fn replace_shown(&mut self, app: &App, leave: LeavePermit, machine: Machine, shown: Showing) {
        // Hidden first, so that what it tells the daemon as it goes reaches the daemon of its own thread.
        let dialog = self.stack().dialog();
        let about = match self.stack().keys() {
            Layer::Dialog(kind) => self.dialogs.borrow().get(kind).about_the_thread(),
            over => over == Layer::Column(Column::Details),
        };
        if about && let Some(kind) = self.cover.take_dialog() {
            self.hide(app, kind);
        }
        self.controls.reset();
        let companions = self.panes.close_all();
        for companion in &companions {
            self.release_companion(app, *companion);
        }
        // The details are the thread's, and the list goes with the dialog it showed under.
        let goes =
            |beneath: &Column| *beneath == Column::Details || (dialog.is_some() && self.stack().dialog().is_none());
        if let Some(beneath) = self.stack().column().filter(goes) {
            self.cover.take_column();
            self.hide_column(beneath);
        }
        let shown = match shown {
            Showing::Thread(conversation) => PageContents::Thread(conversation),
            Showing::New(new) => {
                self.daemons.open_new_thread(*new);
                PageContents::New(UnstartedThread::default())
            }
        };
        self.explicit_draft = false;
        if let PageContents::Thread(conversation) = &*self.page.shown {
            let conversation = conversation.borrow();
            if let Some(id) = conversation.thread().started_by {
                if let Some(top) = conversation.reading_position() {
                    self.navigation.reading.insert(id, top);
                } else {
                    self.navigation.reading.remove(&id);
                }
            }
        }
        self.page.show(leave, shown);
        self.page.fit_lane();
        self.on = machine;
        self.see_new();
        self.page.find.close();
        self.visited = None;
        self.arrived(app);
        let changed = !companions.is_empty() || !self.panes.companions().is_empty();
        if about || (changed && !self.stack().covered()) {
            self.reveal(app);
        } else {
            if changed {
                self.frame(app);
                self.marks.panes(app);
            }
            self.marks.list(app);
        }
    }

    /// The edit of a waiting message the thread's box held as it left the page goes on, or ends, as the page shows
    /// the thread again.
    pub(super) fn take_up_edit(&mut self, app: &App, id: ThreadAt) {
        match self.daemons.take_up_edit(id) {
            Some(EditTakenUp::Editing(message)) => {
                if let PageContents::Thread(conversation) = &*self.page.shown {
                    conversation.borrow_mut().set_editing(app, Some(message));
                }
            }
            Some(EditTakenUp::InBox) => {
                self.note("The message being edited no longer waits. The edit is in the box.".to_owned());
            }
            Some(EditTakenUp::Ended) | None => {}
        }
    }

    /// Of a thread deleted.
    pub(super) fn forget(&mut self, started_by: SendId) {
        self.interface.keep_panes(started_by, None);
        self.interface.remember(&[started_by], None);
        self.navigation.reading.remove(&started_by);
    }

    pub(super) fn let_go(&mut self, app: &App, id: ThreadAt, why: String) {
        self.daemons.let_go(id);
        match self.conversation_of(id).zip(self.page.shown.leave()) {
            Some((conversation, leave)) => {
                let thread = conversation.borrow().thread();
                // Not the thread's own folder, which may be a worktree deleted with it, or one made for it alone where
                // it had no project.
                let on = self.list.on(id.machine);
                let folder =
                    on.project(thread.project).map_or_else(|| thread.folder.clone(), |project| project.folder.clone());
                let new = Showing::New(Box::new(NewThread::named(Some(thread.agent.clone()), folder)));
                self.replace_shown(app, leave, id.machine, new);
                self.empty_box(app);
                self.page.notes = vec![
                    format!("The daemon no longer has this thread: {why}. Enter starts a new thread here.").into(),
                ];
            }
            // As the page stops being the thread, its pane closes, so that nothing keyed on the number can reach what
            // the daemon may hold under it now. The daemon closes it, not the user, so what is over the page, and an
            // open on its way, stay.
            None => {
                self.page.message_box.take_notes(id);
                self.navigation.find_after.take_if(|(waits, ..)| *waits == id);
                if let Some(pane) = self.companions.children().get(&id) {
                    let (title, _) = pane.named(&self.list, self.on);
                    let named = match title.is_empty() {
                        true => "the thread of a pane".to_owned(),
                        false => format!("the thread “{title}”"),
                    };
                    self.take_away(app, Companion::Child(id));
                    self.frame(app);
                    match self.stack().covered() {
                        true => self.marks.panes(app),
                        false => self.give_keys(app),
                    }
                    self.note(format!("The daemon no longer has {named}: {why}. Its pane is closed."));
                }
            }
        }
        self.marks.page(app);
    }

    pub(super) fn refuse_open(&mut self, app: &App, reason: &str) {
        self.navigation.find_after = None;
        if self.stack().dialog() == Some(DialogKind::Search) {
            self.dialogs.borrow_mut().search.tell(format!("Cannot open it: {}", shown_reason(app, reason)));
            self.marks.over(app);
        } else {
            self.list.refuse(app, reason);
        }
    }

    /// A side chat's hit is lit in its pane, as the thread shown's is on the page.
    pub(super) fn find_waiting(&mut self, app: &App) {
        let Some((thread, query, item)) = self.navigation.find_after.take() else { return };
        let beside = self.child(thread).filter(|_| self.is_side_chat_pane(thread)).cloned();
        match beside {
            _ if self.stack().covered() => {}
            _ if self.shown_id() == Some(thread) => return self.open_find(app, Some(&query), Some(item)),
            Some(conversation) => {
                conversation.borrow_mut().find(app, &query, Some(item));
                return self.marks.pane(app, Companion::Child(thread));
            }
            None => {}
        }
        let opening =
            self.navigation.side_chat_wanted == Some(thread) || self.companions.children().contains_key(&thread);
        if self.navigation.wanted == Some(thread) || opening {
            self.navigation.find_after = Some((thread, query, item));
        }
    }
}
