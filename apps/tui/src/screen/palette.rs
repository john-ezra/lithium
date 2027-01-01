//! Search resolves commands before covering the current view. Check the target again after uncovering it.
use super::*;
use lithium_client::listing::{NEW_THREAD, Shelf};
use lithium_client::search::{self as searching, Here, KeysOrigin, Offered, Standing};

pub(super) fn listen(screen: &Rc<RefCell<Screen>>) {
    screen.borrow().dialogs.borrow().search.on_typed(crate::find::after_pause(
        screen,
        search::PAUSE,
        Screen::search_typed,
        Screen::search_due,
    ));
}

#[derive(PartialEq, Eq)]
struct Origin {
    machine: Machine,
    agent: Option<String>,
    thread: Option<ThreadAt>,
    child: Option<ThreadAt>,
    draft: Option<Arc<NewThread>>,
    focus: Layer,
    row: Option<Spot>,
}

impl Origin {
    fn prioritize(&self, palette: &mut searching::Palette) {
        use Command::*;
        let (title, actions): (_, &[Command]) = match (self.focus, self.row) {
            (_, Some(Spot::Project(_))) => (
                "Project actions",
                &[NewThread, RenameProject, LocateProject, ProjectSettings, AddToMachine, RemoveProject],
            ),
            (_, Some(Spot::Shelf(Shelf::Settled))) => ("Settled threads", &[ArchiveSettled]),
            (_, Some(Spot::Draft(_))) => ("Draft actions", &[NewThread, Delete]),
            (Layer::Pane(Companion::Terminal(_)), _) => (
                "Terminal actions",
                &[TerminalNew, Terminal, ClosePane, SplitRight, SplitDown, SplitLeft, SplitUp, ZoomPane],
            ),
            (Layer::Pane(Companion::Child(_)), _) => {
                ("Conversation actions", &[Rename, Settle, ToggleRead, AddToChat, Steps, Links, DeleteSideChat])
            }
            (Layer::Pane(_), _) => ("Pane actions", &[ZoomPane, SplitRight, SplitDown, SplitLeft, SplitUp, ClosePane]),
            (_, None) if self.thread.is_none() => {
                ("Draft actions", &[Project, Host, Branch, Worktree, Model, Mode, Delete])
            }
            _ => ("Thread actions", lithium_client::asking::THREAD_ACTIONS),
        };
        palette.prioritize(title, actions.to_vec());
    }
}

pub(super) struct SearchTarget {
    origin: Origin,
    destinations: HashMap<Command, Spot>,
    project: Option<ProjectAt>,
    placement: Option<lithium_client::data::ThreadPlace>,
    queued: Vec<ItemId>,
    /// Those the running turn's agent holds, which sending now has it read.
    unread: Vec<ItemId>,
    turn: Option<ItemId>,
    unseen: Option<(ItemId, bool)>,
    request: Option<conversation::ReviewTarget>,
}

impl SearchTarget {
    pub(super) fn still_applies(&self, command: Command, current: &Self) -> bool {
        self.origin == current.origin
            && match command {
                Command::SendNow => {
                    self.turn == current.turn && self.queued == current.queued && self.unread == current.unread
                }
                Command::EditQueued => self.queued == current.queued,
                Command::Review => self.request == current.request,
                Command::Stop => self.turn == current.turn,
                Command::ToggleRead => self.unseen == current.unseen,
                Command::Pin => self.placement.map(|p| p.pinned) == current.placement.map(|p| p.pinned),
                Command::Settle => self.placement.map(|p| p.settled) == current.placement.map(|p| p.settled),
                Command::AddToMachine
                | Command::RemoveProject
                | Command::LocateProject
                | Command::RenameProject
                | Command::ProjectSettings
                | Command::Delete
                | Command::Rename => self.project == current.project,
                _ => true,
            }
    }
}

impl Screen {
    /// Search and the guides act on the same selection, even when one opens another.
    pub(super) fn show_search(&mut self, app: &App, command: Command) {
        if matches!(self.stack().dialog(), Some(DialogKind::Search | DialogKind::Keys | DialogKind::Help)) {
            self.put_away(app);
        }
        // The keys view needs the current selection and any shortcuts the current prompt accepts.
        self.flush(app);
        // Asked before the view covers it, since what works depends on what has the keyboard.
        let (which, palette) = if command == Command::Keys {
            (DialogKind::Keys, searching::Palette::keys(self.keys_here(), &self.keys.borrow()))
        } else {
            let mut target = self.search_target(app);
            let offered = self.palette_commands(app, &mut target);
            let pages =
                if self.works(app, Command::Settings) { crate::settings::Section::searched() } else { Vec::new() };
            let mut palette = searching::Palette::search(offered, pages, self.shown_id());
            target.origin.prioritize(&mut palette);
            if command == Command::Commands {
                palette.typed(searching::ACTIONS_ONLY);
            }
            self.searched = Some(target);
            (DialogKind::Search, palette)
        };
        self.over_selection(app, which);
        self.dialogs.borrow_mut().search.show(palette);
        self.marks.over(app);
    }

    pub(super) fn over_selection(&mut self, app: &App, which: DialogKind) {
        let focused = app.focused();
        if self.stack().covered() {
            match self.stack().keys() {
                Layer::Dialog(dialog) => {
                    self.dialogs.borrow().get(dialog).view().visible(false);
                }
                Layer::Column(Column::Threads) => self.list.covered(),
                _ => {}
            }
            let dialog = self.cover.take_dialog();
            self.cover.remember_search(dialog, focused);
        }
        self.put_up(app, which);
    }

    pub(super) fn keys_here(&self) -> KeysOrigin {
        let (heading, hints) = match self.stack().keys() {
            Layer::Dialog(kind) => self.dialogs.borrow().get(kind).keys(),
            Layer::Column(Column::Threads) => (Here::List.heading(), self.list.listed_keys()),
            Layer::Column(Column::Details) => (Here::Details.heading(), details::HINTS.to_vec()),
            Layer::Pane(Companion::Child(id))
                if let Some(child) = self.child(id)
                    && child.borrow().holds_keys() =>
            {
                (Here::Review.heading(), child.borrow().answer_hints())
            }
            Layer::Pane(companion) if let Some(pane) = self.companions.get(companion) => {
                (Here::Pane(pane.kind()).heading(), pane.keys())
            }
            Layer::Page(PageLayer::Review) if let Some(page) = self.page_conversation() => {
                (Here::Review.heading(), page.borrow().answer_hints())
            }
            _ => (Here::Page.heading(), self.page.named.all()),
        };
        KeysOrigin { heading, own: hints }
    }

    /// Return the keyboard to the view that opened search or a guide.
    pub(super) fn put_away(&mut self, app: &App) {
        let Some((dialog, focused)) = self.cover.take_searched_from() else { return self.reveal(app) };
        if let Some(kind) = self.cover.take_dialog() {
            self.hide(app, kind);
        }
        self.cover.restore_dialog(dialog);
        if let Some(dialog) = dialog {
            self.dialogs.borrow().get(dialog).view().visible(true);
        }
        self.frame(app);
        match self.stack().keys() {
            Layer::Dialog(dialog) => self.dialogs.borrow_mut().get_mut(dialog).shown_again(app),
            Layer::Column(Column::Threads) => self.list.shown_again(),
            _ => {}
        }
        if let Some(focused) = focused {
            app.focus(&focused);
        }
        self.marks.over(app);
        // The page beside the threads gets back its room beside the details.
        if self.page_shows() {
            self.marks.page(app);
        }
    }

    fn search_typed(&mut self, app: &App) -> u64 {
        let typed = self.lend(app, DialogKind::Search, |dialogs, around| dialogs.search.typed(around));
        if matches!(self.stack().dialog(), Some(DialogKind::Search | DialogKind::Keys)) {
            self.marks.over(app);
        }
        typed
    }

    fn search_due(&mut self, app: &App, typed: u64) {
        self.lend(app, DialogKind::Search, |dialogs, around| dialogs.search.due(typed, around));
        if matches!(self.stack().dialog(), Some(DialogKind::Search | DialogKind::Keys)) {
            self.marks.over(app);
        }
    }

    pub(super) fn refresh_search(&mut self, app: &App) {
        if self.stack().dialog() == Some(DialogKind::Search) {
            let reason = crate::slash::reason(Command::Compact, &self.model_of(self.chat_acted_on()));
            if self.dialogs.borrow_mut().search.compact_availability(reason.map(str::to_owned)) {
                self.marks.over(app);
            }
        }
    }

    pub(super) fn run_searched(&mut self, app: &App, command: Command) {
        let current = self.search_target(app);
        if !self.searched.take().is_some_and(|before| {
            before.still_applies(command, &current)
                && before.destinations.get(&command).copied() == self.destination(command)
        }) {
            self.remark(app, "The search target changed. Choose the action again.".to_owned());
        } else if let Some(why) = self.action_reason(app, command) {
            self.remark(app, why);
        } else {
            self.run(app, command);
        }
        self.marks.page(app);
    }

    pub(super) fn search_target(&self, app: &App) -> SearchTarget {
        // Search closes an active review and returns to the same conversation's box.
        let focus = match self.stack().keys() {
            Layer::Page(PageLayer::Review) => Layer::Page(PageLayer::MessageBox),
            focus => focus,
        };
        let row = match focus {
            Layer::Column(Column::Threads) => self.list.chosen(app),
            Layer::Dialog(DialogKind::Settings) => self.dialogs.borrow().settings.archived_thread().map(Spot::Thread),
            _ => None,
        };
        let child = match self.stack().keyed_companion() {
            Some(Companion::Child(id)) => Some(id),
            _ => None,
        };
        let model = self.model();
        let model = child.map_or(model, |id| model.for_thread(id));
        let thread = model.thread_shown();
        let origin = Origin {
            machine: self.on,
            agent: model.agent(),
            thread: self.shown_id(),
            child,
            draft: self.new_shown(),
            focus,
            row,
        };
        let queued = thread
            .iter()
            .flat_map(|t| t.waiting.iter().filter(|item| t.users_waiting(item.id)).map(|item| item.id))
            .collect();
        let unread = thread
            .iter()
            .flat_map(|t| t.waiting.iter().filter(|item| t.waits_to_be_read(item.id)).map(|item| item.id))
            .collect();
        let placement = match row {
            Some(Spot::Thread(id)) => self.list.read().threads.get(&id).map(|thread| thread.place),
            None => thread.as_ref().map(|thread| thread.place),
            _ => None,
        };
        SearchTarget {
            placement,
            origin,
            destinations: HashMap::new(),
            project: self.action_project(app),
            queued,
            unread,
            unseen: thread.as_ref().and_then(|t| Some((t.ended?, t.unseen()))),
            turn: thread.and_then(|thread| thread.running_turn),
            request: match child {
                Some(id) => self.child(id).and_then(|child| child.borrow().pending()),
                _ => self.page_conversation().and_then(|page| page.borrow().pending()),
            },
        }
    }

    pub(super) fn action_reason(&self, app: &App, command: Command) -> Option<String> {
        let owner = self.stack().owner(command);
        let side_chat_lacks = self
            .stack()
            .companion()
            .and_then(|pane| self.companions.get(pane))
            .is_some_and(|pane| Reaches::of(pane_keys(pane)).lacks(command));
        let works = self.works(app, command);
        let own = match () {
            () if works => None,
            () if self.page_list_action(command) => self.list.why_not_at(command, self.action_row(app, command)),
            () => self.reading(owner, command, |feature, model| feature.why_not(app, command, model)).flatten(),
        };
        let standing = Standing {
            place: self.stack().place(),
            covered: self.stack().dialog().is_some_and(|kind| !kind.handles(command) || !works)
                || self.list.asks_the_user(),
            side_chat_lacks,
            kept: owner != Owner::Pane && self.answers(owner, command).is_none(),
            composer: self.context().composer,
            reviews: keys::can_review(&self.seen(app)),
            works,
            own,
            starting: self.starting(),
            thread: self.shown_id().is_some(),
            reachable: self.reachable(),
        };
        searching::unavailable(command, &standing)
    }

    pub(super) fn action_key(&self, app: &App, command: Command) -> Option<String> {
        keys::key_shown(&self.keys.borrow(), command, &self.seen(app))
    }

    fn palette_commands(&self, app: &App, search: &mut SearchTarget) -> Vec<Offered> {
        let titled = |chat| {
            let thread = self.model_of(chat).thread_shown();
            thread.map_or_else(|| NEW_THREAD.to_owned(), |thread| self.list.titled(self.on, &thread))
        };
        let jumps = self.jump_rows();
        let project_row = matches!(search.origin.row, Some(Spot::Project(_)));
        // A project's row has commands of its own, and those that rename or delete a thread do nothing on it.
        let listed = keys::COMMANDS.iter().filter(|entry| {
            entry.listed && !(project_row && matches!(entry.command, Command::Delete | Command::Rename))
        });
        let offered = listed.map(|listed| {
            let command = listed.command;
            let owner = self.stack().owner(command);
            let unavailable = self.action_reason(app, command);
            let destination = match command {
                Command::Jump(row) => Spot::jump(&jumps, row),
                _ => self.destination(command),
            };
            let target = match self.instance(owner, command) {
                _ if let Some(spot) = destination => {
                    search.destinations.insert(command, spot);
                    self.list.title_of(spot)
                }
                _ if unavailable.is_some() => None,
                _ if self.stack().dialog().is_some_and(|kind| kind.handles(command)) => {
                    search.origin.row.and_then(|spot| self.list.title_of(spot))
                }
                _ if command == Command::ArchiveSettled => Some("All projects".to_owned()),
                _ if owner == Owner::List || matches!(command, Command::ProjectSettings | Command::AddToMachine) => {
                    self.action_row(app, command).and_then(|spot| self.list.title_of(spot))
                }
                Some(Instance::Pane(opened)) => match opened.companion {
                    Companion::Child(id) => self.daemons.thread(id).map(|thread| thread_title(&thread)),
                    _ => None,
                },
                _ if !searching::acts_on_page(command) => None,
                feature => Some(titled(feature.map_or(Chat::Main, |feature| self.chat_of(&feature)))),
            };
            Offered {
                command,
                target,
                title: self.command_title(app, command),
                slash: crate::slash::name(command),
                key: unavailable.is_none().then(|| self.action_key(app, command)).flatten(),
                unavailable,
            }
        });
        offered.collect()
    }

    pub(super) fn command_title(&self, app: &App, command: Command) -> &'static str {
        let owner = self.stack().owner(command);
        if owner == Owner::Shell {
            return self.shell_title(command);
        }
        if self.page_list_action(command) {
            return self.list.title_at(command, self.action_row(app, command));
        }
        let title = self.reading(owner, command, |feature, model| feature.title(app, command, model));
        title.unwrap_or(keys::entry_of(command).title)
    }
}
