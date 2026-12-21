//! Search resolves commands before covering the current view. Check the target again after uncovering it.
use super::*;
use crate::search::KeysOrigin;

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

pub(super) struct SearchTarget {
    origin: Origin,
    destinations: HashMap<Command, Spot>,
    queued: Vec<ItemId>,
    turn: Option<ItemId>,
    unseen: Option<(ItemId, bool)>,
    request: Option<conversation::ReviewTarget>,
}

impl SearchTarget {
    fn still_applies(&self, command: Command, current: &Self) -> bool {
        self.origin == current.origin
            && match command {
                Command::SendNow => self.turn == current.turn && self.queued == current.queued,
                Command::EditQueued => self.queued == current.queued,
                Command::Review => self.request == current.request,
                Command::Stop => self.turn == current.turn,
                Command::ToggleRead => self.unseen == current.unseen,
                _ => true,
            }
    }
}

impl Screen {
    /// The other of the palette and the keys view goes first, so that this one shows over what that one covered.
    pub(super) fn show_search(&mut self, app: &App, which: DialogKind) {
        if matches!(self.stack().dialog(), Some(DialogKind::Search | DialogKind::Keys)) {
            self.put_away(app);
        }
        // The keys view lists the keys of what it goes over as they are drawn.
        self.flush(app);
        // Asked before the view covers it, since what works depends on what has the keyboard.
        let (offered, from) = match which {
            DialogKind::Keys => (Vec::new(), Some(self.keys_here())),
            _ => {
                let mut target = self.search_target(app);
                let commands = self.palette_commands(app, &mut target);
                self.searched = Some(target);
                (commands, None)
            }
        };
        let settings = self.works(app, Command::Settings);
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
        {
            let search = &mut self.dialogs.borrow_mut().search;
            match from {
                Some(from) => search.show_keys(from, &self.keys.borrow()),
                None => search.show(self.shown_id().map(|shown| shown.id), offered, settings),
            }
        }
        self.marks.over(app);
    }

    fn keys_here(&self) -> KeysOrigin {
        let (heading, hints) = match self.stack().keys() {
            Layer::Dialog(kind) => self.dialogs.borrow().get(kind).keys(),
            Layer::Column(Column::Threads) => ("Here, in the projects list", self.list.named.all()),
            Layer::Column(Column::Details) => ("Here, in the details", details::HINTS.to_vec()),
            Layer::Pane(Companion::Child(id))
                if let Some(child) = self.child(id)
                    && child.borrow().holds_keys() =>
            {
                ("Here, in review", child.borrow().answer_hints())
            }
            Layer::Pane(companion) if let Some(pane) = self.companions.get(companion) => pane.keys(),
            Layer::Page(PageLayer::Review) if let Some(page) = self.page_conversation() => {
                ("Here, in review", page.borrow().answer_hints())
            }
            _ => ("Here, on the page", self.page.named.all()),
        };
        KeysOrigin { heading, own: hints.into_iter().filter(|hint| hint.command.is_none()).collect() }
    }

    /// The palette or the keys view goes, and what it went over shows again as it was.
    pub(super) fn put_away(&mut self, app: &App) {
        let Some((dialog, focused)) = self.cover.take_searched_from() else { return self.reveal(app) };
        self.hide(app, DialogKind::Search);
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
            let reason = crate::slash::reason(Command::Compact, &self.model());
            if self.dialogs.borrow_mut().search.compact_availability(reason) {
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
            self.note("The search target changed. Choose the action again.".to_owned());
        } else if let Some(why) = self.action_reason(app, command) {
            self.note(why.to_owned());
        } else {
            self.run(app, command);
        }
        self.marks.page(app);
    }

    fn search_target(&self, app: &App) -> SearchTarget {
        // Search closes an active review and returns to the same conversation's box.
        let focus = match self.stack().keys() {
            Layer::Page(PageLayer::Review) => Layer::Page(PageLayer::MessageBox),
            focus => focus,
        };
        let row = (focus == Layer::Column(Column::Threads)).then(|| self.list.chosen(app)).flatten();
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
        SearchTarget {
            origin,
            destinations: HashMap::new(),
            queued,
            unseen: thread.as_ref().and_then(|t| Some((t.ended?, t.unseen()))),
            turn: thread.and_then(|thread| thread.running_turn),
            request: match child {
                Some(id) => self.child(id).and_then(|child| child.borrow().pending()),
                _ => self.page_conversation().and_then(|page| page.borrow().pending()),
            },
        }
    }

    fn action_reason(&self, app: &App, command: Command) -> Option<&'static str> {
        let entry = keys::entry_of(command);
        if !entry.offered(self.stack().place()) {
            return Some(if entry.place == CommandPlace::List {
                "Open the projects list"
            } else {
                "Focus the conversation"
            });
        }
        if entry.place != CommandPlace::Anywhere && (self.stack().dialog().is_some() || self.list.asks_the_user()) {
            return Some("Close the current dialog first");
        }
        if let Some(child @ Companion::Child(_)) = self.stack().companion()
            && entry.page_order.is_some()
            && !self.companions.get(child).is_some_and(|pane| Reaches::of(pane).pane(command))
        {
            return Some("Focus the main conversation");
        }
        if command.sends() && !self.context().composer {
            return Some("Focus the message box");
        }
        if command == Command::Review && !self.stack().keys().can_review() {
            return Some("Focus the message box or side chat");
        }
        if self.works(app, command) {
            return None;
        }
        if crate::slash::name(command).is_some() {
            let model = self.model();
            let target = self.instance(entry.owner, command, Seat::Keys).and_then(|instance| instance.beside());
            let model = target.map_or(model, |id| model.for_thread(id));
            if let Some(reason) = crate::slash::reason(command, &model) {
                return Some(reason);
            }
        }
        Some(match command {
            Command::Back | Command::Forward => "No further history",
            Command::PreviousThread | Command::NextThread => "No other thread to open",
            Command::PreviousProject | Command::NextProject => "No other project to open",
            Command::Focus(_) => "No pane in that direction",
            Command::NextPane | Command::PreviousPane | Command::ZoomPane | Command::ResizePane(_) => {
                "Open another pane"
            }
            Command::Jump(_) => "No thread in this position",
            Command::SendNow => "Needs a waiting message and a running turn",
            Command::EditQueued => "No waiting message",
            Command::Queue | Command::SendAndNew | Command::SendInBackground => "Write a message first",
            Command::OpenImage => "Attach an image first",
            Command::AddToChat | Command::DeleteSideChat => "Focus a side chat",
            Command::TerminalNew | Command::TerminalClose | Command::TerminalScroll(_) => "Focus a terminal",
            Command::PullRequest => "No pull request here",
            Command::Review => "No approval or question waiting",
            Command::Stop => "No running turn",
            Command::PreviousTurn => "No previous turn",
            Command::NextTurn => "No next turn",
            Command::Rewind | Command::Fork => "Needs a previous turn",
            _ if entry.owner == Owner::List => "Choose a suitable row in Projects",
            _ if entry.owner == Owner::Pane => "Focus the matching pane",
            _ if self.shown_id().is_none() => "Open a thread first",
            _ if !self.reachable() => "Reconnect to the machine",
            Command::ToggleRead => "Needs a completed turn",
            _ => "Unavailable in this thread",
        })
    }

    pub(super) fn action_key(&self, app: &App, command: Command) -> Option<String> {
        let stack = self.stack();
        self.keys.borrow().effective(command, |key| {
            let key = &crate::keys::event(key);
            for (layer, before) in stack.walk() {
                for ahead in before {
                    let pressed =
                        self.pressed(key, |other| ahead.holds(keys::entry_of(other)).then(|| self.works(app, other)));
                    match pressed {
                        KeyResolution::Runs(found) => return found == command,
                        KeyResolution::Idle if ahead.stops_idle() => return false,
                        _ => {}
                    }
                }
                match layer {
                    Layer::Pane(id) => {
                        let Some(pane) = self.companions.get(id) else { return false };
                        let reaches = Reaches::of(pane);
                        let local = self.pressed(key, |other| reaches.pane(other).then(|| self.works(app, other)));
                        return match local {
                            KeyResolution::Runs(found) => found == command,
                            KeyResolution::Idle if self.moves(key) => false,
                            _ if pane.holds_keys() => false,
                            _ => {
                                self.pressed(key, |other| reaches.thread(other).then(|| self.works(app, other)))
                                    == KeyResolution::Runs(command)
                            }
                        };
                    }
                    Layer::Column(Column::Threads) => {
                        return self.pressed(key, |other| Some(self.works(app, other))) == KeyResolution::Runs(command);
                    }
                    Layer::Dialog(_) => return false,
                    Layer::Page(page) if page.holds_keys() => return false,
                    _ => {}
                }
            }
            false
        })
    }

    fn palette_commands(&self, app: &App, search: &mut SearchTarget) -> Vec<search::OfferedCommand> {
        let thread = self
            .model()
            .thread_shown()
            .map(|thread| self.list.titled(self.on, &thread))
            .unwrap_or_else(|| "New thread".to_owned());
        let jumps = self.jump_rows();
        let offered = keys::COMMANDS.iter().filter(|entry| entry.listed).map(|entry| {
            let command = entry.command;
            let unavailable = self.action_reason(app, command);
            let destination = match command {
                Command::Jump(row) => Spot::jump(&jumps, row),
                _ => self.destination(command),
            };
            let target = match self.instance(entry.owner, command, Seat::Keys) {
                _ if let Some(spot) = destination => {
                    search.destinations.insert(command, spot);
                    self.list.title_of(spot)
                }
                _ if unavailable.is_some() => None,
                Some(Instance::List) if self.stack().place() == CommandPlace::List => {
                    search.origin.row.and_then(|spot| self.list.title_of(spot))
                }
                Some(Instance::Pane(opened)) => match opened.companion {
                    Companion::Child(id) => self.daemons.thread(id).map(|t| t.title().into_owned()),
                    _ => None,
                },
                _ if entry.place == CommandPlace::Anywhere || matches!(command, Command::Usage | Command::Pair) => None,
                _ => Some(thread.clone()),
            };
            search::OfferedCommand {
                command,
                target,
                unavailable,
                title: self.command_title(app, command),
                slash: crate::slash::name(command),
                key: unavailable.is_none().then(|| self.action_key(app, command)).flatten(),
            }
        });
        offered.collect()
    }

    pub(super) fn command_title(&self, app: &App, command: Command) -> &'static str {
        let entry = keys::entry_of(command);
        if entry.owner == Owner::Shell {
            return self.shell_title(command);
        }
        let title = self.reading(entry.owner, command, Seat::Keys, |feature, model| feature.title(app, command, model));
        title.unwrap_or(entry.title)
    }
}
