//! The shell: what remains of the window when its views are taken out. It lays the frame out as the terminal
//! interface lays out its screen (the projects column on the left; the page, its activity line, its message box and
//! the keys line in the middle; the details column on the right; and a layer over everything for a dialog or a
//! confirmation), holds what the window shows, says what is up for the client library to route each key down it, in
//! [`routing`], runs its own commands, and carries out what views ask, in [`asks`]. The page's thread's panes fill the
//! middle, in [`workspace`]. The keys of what has the keys are named where it is, in [`keys_line`].

mod asks;
mod confirming;
mod controls;
mod dividers;
mod keys_line;
mod navigation;
mod not_taken;
mod notified;
mod quitting;
mod reopening;
mod routing;
mod workspace;

use crate::Places;
use crate::daemons::{self, Daemons, Link, Told};
use crate::feature::{Features, Heard, Opening, Place, Registered};
use crate::features;
use crate::frame::Frame;
use crate::keys::{
    self, Answers, COMMANDS, Column, Command, CommandPlace, DialogKind, KeyContext, KeyResolution, Layer, Owner,
    PageLayer, Routed, Shown, Stack, ThreadPane, entry_of, owner_of,
};
use crate::look::{self, HAIRLINE, Look, MARGIN, TEXT, UNIT};
use crate::shown::{PaneOf, Showing};
use asks::Wanted;
use confirming::{Asker, Confirming};
use gpui::{
    AnyElement, App, AppContext, Bounds, Context, CursorStyle, Div, EntityId, FocusHandle, InputPreference,
    InteractiveElement, IntoElement, KeyUpEvent, Keystroke, KeystrokeEvent, MouseButton, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Render, StyleRefinement, Styled, Subscription, TitlebarOptions, WeakFocusHandle, Window,
    WindowBounds, WindowOptions, deferred, div, prelude::*, px, size,
};
use lithium_client::daemons::Page;
use lithium_client::keys::{PaneKeys, Press, Reaches};
use lithium_client::launch::Request;
use lithium_client::listing::BUTTONS;
use lithium_client::machine::ThreadAt;
use lithium_client::panes::Pane;
use lithium_client::search::{self, Here, KeysOrigin, Offered, Standing};
use navigation::Navigation;
use routing::{Hearing, Seen};
use std::path::Path;

/// Opens the window, on the machine named `on` where one is, and once the library has started, what `request` asks.
pub fn open(places: Places, on: Option<String>, request: Request, cx: &mut App) {
    keys::start(places.state.as_deref(), cx);
    cx.set_global(Showing::default());
    daemons::start(on, cx);
    crate::notify::start(places.state.as_deref(), cx);
    let state = places.state.clone();
    let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions { title: Some("Lithium".into()), ..Default::default() }),
        app_id: Some("lithium-gui".to_owned()),
        window_min_size: Some(size(px(480.), px(320.))),
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| {
        let shell = cx.new(|cx| Shell::new(state.as_deref(), request, window, cx));
        cx.new(|cx| gpui_component::Root::new(shell, window, cx))
    })
    .detach_and_log_err(cx);
    // One window is the app, so closing it ends the app, on macOS too.
    cx.on_window_closed(|cx, _| cx.quit()).detach();
    cx.activate(true);
}

pub struct Shell {
    features: Features,
    frame: Frame,
    /// The dialog shown over everything.
    dialog: Option<DialogKind>,
    /// On first launch the empty workspace stays out of view until setup ends.
    welcoming: bool,
    /// The column with the keys, as Alt and an arrow or a click gives them.
    column: Option<Column>,
    /// The key last pressed, until it is let go: GPUI tells the shell no key held down, so a press of it again is the
    /// key repeating.
    down: Option<Keystroke>,
    /// Asked by a view, over everything while the user decides.
    confirming: Option<Confirming>,
    /// How wide the dialog or the confirmation was last drawn, which its keys are broken to.
    dialog_wide: Pixels,
    /// The thread the page is to show once the library holds it.
    wanted: Option<Wanted>,
    /// A side chat to open beside its thread once the page shows that thread.
    side_chat_wanted: Option<ThreadAt>,
    /// While the page's new thread starts: whether a new thread's page follows, rather than the thread it makes.
    then_new: Option<bool>,
    navigation: Navigation,
    /// Focused while nothing that takes typing has the keys, so that keys still reach the window.
    own: FocusHandle,
    /// What GPUI had focused when the shell last drew.
    focused: Option<WeakFocusHandle>,
    workspace: workspace::Workspace,
    /// What the app was started to open, until the library has started.
    launch: Option<Request>,
    _subscriptions: Vec<Subscription>,
}

impl Shell {
    fn new(state: Option<&Path>, request: Request, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut features = Features::default();
        features::register(&mut features, window, cx);
        let shell = cx.weak_entity();
        // Ahead of everything else that hears a key, so that the table's commands run before a field types the key.
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            let taken = shell.update(cx, |shell, cx| shell.pressed(event, window, cx)).unwrap_or(false);
            if taken {
                cx.stop_propagation();
            }
        });
        let appearance = cx.observe_window_appearance(window, |_, window, cx| look::appeared(window.appearance(), cx));
        let activation = cx.observe_window_activation(window, |shell: &mut Self, window, cx| {
            if window.is_window_active() {
                keys::read_again(cx);
                shell.navigation.visit(window, cx);
            }
        });
        let told = cx.subscribe_in(&Daemons::entity(cx), window, |shell: &mut Self, _, told, window, cx| {
            shell.told(told, window, cx);
        });
        let mut subscriptions = vec![keys, appearance, activation, told];
        // GPUI's focus says who has the keys, however it moved: a click, a key, or a field taking it.
        for feature in features.all() {
            if let Some(focus) = feature.focus(cx) {
                let id = feature.id;
                subscriptions
                    .push(cx.on_focus_in(&focus, window, move |shell, window, cx| shell.focused(id, window, cx)));
            }
        }
        let mut shell = Self {
            features,
            frame: Frame::new(state),
            dialog: None,
            welcoming: false,
            column: None,
            down: None,
            confirming: None,
            dialog_wide: crate::dialog::WIDE,
            wanted: None,
            side_chat_wanted: None,
            then_new: None,
            navigation: Navigation::default(),
            own: cx.focus_handle(),
            focused: None,
            workspace: workspace::Workspace::new(state),
            launch: Some(request),
            _subscriptions: subscriptions,
        };
        Self::ask_before_closing(window, cx);
        Self::open_chosen(window, cx);
        shell.give_keys(window, cx);
        shell
    }

    /// Every view hears it, each pane's too.
    fn tell_all(&self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        for view in self.features.all().chain(self.workspace.views()) {
            view.heard(heard, window, cx);
        }
    }

    fn told(&mut self, told: &Told, window: &mut Window, cx: &mut Context<Self>) {
        match told {
            Told::Link => {
                if Daemons::global(cx).client().is_some()
                    && let Some(request) = self.launch.take()
                {
                    self.launched(request, window, cx);
                }
                self.reopen_if_newer(window, cx);
                self.follow(cx);
                self.tell_all(Heard::Link, window, cx);
            }
            Told::Notice(lithium_client::client::Notice::InterfaceUpdated) => self.reopen(window, cx),
            Told::Notice(notice) => {
                self.page_hears(notice, window, cx);
                self.navigation.visit(window, cx);
                self.tell_all(Heard::Notice(notice), window, cx);
            }
        }
    }

    /// The library follows what the window shows.
    fn follow(&self, cx: &App) {
        if let Some(client) = Daemons::global(cx).client() {
            client.show(Showing::global(cx).shown(crate::features::answering(cx)));
        }
    }

    /// What can have the keys, as it stands: the dialog, the column, and what the page's views have open.
    fn stack(&self, cx: &App) -> Stack<PaneOf> {
        let mut thread = ThreadPane::default();
        for place in [Place::Page, Place::Request, Place::MessageBox] {
            let Some(view) = self.features.at(place) else { continue };
            let open = view.key_state(cx).page;
            thread.finding |= open.finding;
            thread.menu |= open.menu;
            thread.choosing = thread.choosing.or(open.choosing);
            thread.reviewing |= open.reviewing;
        }
        let pane = match Showing::global(cx).panes().keys() {
            Pane::Companion(pane) => Some(pane),
            Pane::Thread => None,
        };
        Stack { dialog: self.dialog, column: self.column, pane, thread }
    }

    /// The view that hears the layer's keys. Of the page's, the message box hears its menu, its own keys and recalling
    /// what was sent, and the page the rest.
    fn view_of(&self, layer: Layer<PaneOf>) -> Option<&Registered> {
        match layer {
            Layer::Dialog(kind) => self.dialog_view(kind),
            Layer::Column(Column::Threads) => self.features.at(Place::Threads),
            Layer::Column(Column::Details) => self.features.at(Place::Details),
            Layer::Pane(pane) => self.workspace.view(pane),
            Layer::Page(PageLayer::Menu | PageLayer::MessageBox | PageLayer::Typing) => {
                self.features.at(Place::MessageBox)
            }
            Layer::Page(PageLayer::Review) => self.features.at(Place::Request),
            Layer::Page(_) => self.features.at(Place::Page),
        }
    }

    /// The view of this id, a feature's or a pane's.
    fn held(&self, id: EntityId) -> Option<&Registered> {
        self.features.get(id).or_else(|| self.workspace.view(self.workspace.pane_of(id)?))
    }

    fn dialog_view(&self, kind: DialogKind) -> Option<&Registered> {
        self.features.owning(Owner::Dialog(kind))
    }

    /// The view that has the keys.
    fn keyed(&self, cx: &App) -> Option<&Registered> {
        self.view_of(self.stack(cx).keys())
    }

    /// GPUI focused something in the view, as a click on it does: it has the keys, and of the page's, its pane does.
    /// GPUI tells of focus while it draws, when a notice to draw again goes unheard, so it is sent once it is done.
    fn focused(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let (column, moved) = match self.features.get(id).and_then(|feature| feature.place) {
            Some(Place::Threads) => (Some(Column::Threads), false),
            Some(Place::Details) => (Some(Column::Details), false),
            Some(Place::Dialog) => return,
            Some(_) => (None, self.give_pane(Pane::Thread, cx)),
            None => {
                let Some(pane) = self.workspace.pane_of(id) else { return };
                (None, self.give_pane(Pane::Companion(pane), cx))
            }
        };
        if moved || self.column != column {
            self.column = column;
            cx.defer_in(window, |_, _, cx| cx.notify());
        }
    }

    /// GPUI's focus goes back where the shell has the keys whenever it moves outside them. A click focuses whatever
    /// it lands inside of that takes focus: a reply's text, the page beneath its message box, or, on a button or a
    /// divider, the window's root. Of those only a view that takes the keys, as a pane or a column, has them for it,
    /// which [`Self::focused`] hears; anywhere else, what has the keys takes the focus back, so that what is typed goes
    /// there. GPUI tells of no move of its focus in general, but draws the whole window again on each one, so the shell
    /// looks as it draws, and acts once the draw has told the views of it. A confirmation holds the focus itself.
    /// This is the second half of a click: the first, before the click lands, gives the keys to the pane it is in
    /// (`clicked_in`), so the record this follows is already the click's own.
    fn keep_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = window.focused(cx).map(|focused| focused.downgrade());
        if focused == self.focused {
            return;
        }
        self.focused = focused;
        cx.defer_in(window, |shell, window, cx| {
            if shell.confirming.is_some() {
                return;
            }
            if let Some(focus) = shell.keyed(cx).and_then(|view| view.focus(cx))
                && !focus.contains_focused(window, cx)
            {
                window.focus(&focus, cx);
            }
        });
    }

    /// The client library routes the key down what is up, as it does for the terminal interface. A command it runs
    /// runs here; a key no layer takes goes on to what GPUI has focused, which types it. A confirmation takes every key,
    /// and a key the platform says types a character, as AltGr does on many layouts, is typed.
    fn pressed(&mut self, event: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let keystroke = &event.keystroke;
        let repeat = self.down.as_ref() == Some(keystroke);
        self.down = Some(keystroke.clone());
        if self.workspace.touched() {
            cx.notify();
        }
        if keystroke.key == "escape" && self.let_go(window, cx) {
            return true;
        }
        if self.confirming.is_none() && self.controls_key(keystroke, window, cx) {
            return true;
        }
        if self.confirming.is_some() {
            self.confirming_key(keystroke, repeat, window, cx);
            return true;
        }
        if event.input_preference == InputPreference::CharacterInput {
            return false;
        }
        let Some(press) = keys::press(keystroke, repeat) else { return false };
        let bindings = keys::bindings(cx);
        let mut hearing = Hearing { shell: self, keystroke, press: &press, window, cx, revealed: false };
        let routed = keys::route(&bindings, &press, &mut hearing);
        let revealed = hearing.revealed;
        match routed {
            Routed::Run(command) => {
                self.run(command, window, cx);
                true
            }
            Routed::Taken => true,
            // GPUI chose where the key goes before the column gave the keys back, so it is pressed again where they
            // are now, once the window has drawn them there.
            Routed::Passed if revealed => {
                self.down = None;
                let keystroke = keystroke.clone();
                window.defer(cx, move |window, cx| {
                    window.dispatch_keystroke(keystroke, cx);
                });
                true
            }
            Routed::Passed => false,
        }
    }

    /// The projects column hears a key: its own use of it first; then, unless it asks the user something, which its
    /// field types, the command of another view's the key runs, which it runs from the list, or one of its own.
    fn list_key(
        &mut self,
        keystroke: &Keystroke,
        press: &Press,
        runs: Option<Command>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(list) = self.features.at(Place::Threads) else { return false };
        if list.key(keystroke, window, cx) {
            return true;
        }
        if list.key_state(cx).asking {
            return false;
        }
        let own = |command| (owner_of(command) == Owner::List).then(|| list.available(command, cx));
        let command =
            runs.or_else(|| match keys::bindings(cx).pressed(press, CommandPlace::List, own, &self.key_context(cx)) {
                KeyResolution::Runs(command) => Some(command),
                KeyResolution::Idle | KeyResolution::Unbound => None,
            });
        if let Some(command) = command {
            self.run(command, window, cx);
        }
        true
    }

    /// What a rule's `when` in the keybindings file can name, as each view says it of itself.
    fn key_context(&self, cx: &App) -> KeyContext {
        let mut context =
            KeyContext { draft: matches!(Showing::global(cx).page(), Page::New(_)), ..KeyContext::default() };
        let keyed = self.keyed(cx).map(|feature| feature.id);
        for view in self.features.all().chain(self.workspace.views()) {
            view.context(&mut context, keyed == Some(view.id), cx);
        }
        context
    }

    /// Whether the view the table says owns the command can run it now, or the shell, of its own.
    fn can(&self, command: Command, window: &Window, cx: &App) -> bool {
        self.does(command, window, cx) == Some(true)
    }

    /// As [`Shell::can`], but `None` where no part of the app does the command yet.
    fn does(&self, command: Command, window: &Window, cx: &App) -> Option<bool> {
        match owner_of(command) {
            Owner::Shell => self.shell_can(command, window, cx),
            owner => match self.answering(command, cx) {
                Some(view) => Some(view.available(command, cx)),
                // The pane with the keys keeps it from the view that does it, or is not of a kind that does it.
                None => match owner {
                    Owner::Pane => self.keyed_pane(cx).map(|_| false),
                    owner => self.features.owning(owner).map(|_| false),
                },
            },
        }
    }

    /// The pane beside the thread's that has the keys, or has them again once the projects list goes, as the keys see
    /// it.
    fn keyed_pane(&self, cx: &App) -> Option<(PaneOf, PaneKeys)> {
        let pane = self.stack(cx).keyed_companion()?;
        Some((pane, self.workspace.view(pane)?.key_state(cx).pane?))
    }

    /// The view that answers the command where the keys are now, as the client library says: the pane with the keys
    /// for those its kind reaches, and else the view the table names by the command's owner. A command of the shell's
    /// goes to the shell, so none is found here.
    fn answering(&self, command: Command, cx: &App) -> Option<&Registered> {
        self.answered(Answers::of(command, self.keyed_pane(cx))?, command, cx)
    }

    /// Of the views the owner names, the first that can run it, where several do.
    fn answered(&self, answers: Answers<PaneOf>, command: Command, cx: &App) -> Option<&Registered> {
        match answers {
            Answers::Pane(pane) => self.workspace.view(pane),
            Answers::Owner => self.features.doing(owner_of(command), command, cx),
        }
    }

    /// Whether each of the shell's own commands that is built can run.
    fn shell_can(&self, command: Command, window: &Window, cx: &App) -> Option<bool> {
        // As the terminal's screen has it, nothing moves the page while its new thread starts.
        let starting = Daemons::global(cx).snapshot().new_thread().starting;
        match command {
            Command::Quit | Command::ThreadsColumn | Command::DetailsColumn => Some(true),
            Command::Threads => Some(self.column == Some(Column::Threads) || !starting),
            Command::Back | Command::Forward => Some(!starting && self.navigation.destination(command, cx).is_some()),
            // The list knows its rows, which these step among.
            Command::Jump(_) => self.list_can(command, cx).map(|can| !starting && can),
            command if command.cycles() => self.list_can(command, cx).map(|can| !starting && can),
            Command::ThreadActionsCurrent => self.list_can(command, cx),
            Command::Palette | Command::Keys => {
                let kind = Self::shows(command)?;
                self.dialog_view(kind).map(|_| self.dialog != Some(kind))
            }
            Command::Focus(toward) => Some(self.focus_to(toward, window, cx).is_some()),
            // The details column shows them, and says whether the page's thread has any.
            Command::PreviousAgents => self
                .features
                .at(Place::Details)
                .map(|details| self.frame.shows(Column::Details) && details.available(command, cx)),
            command if Self::runs_pane(command) => Some(self.pane_works(command, window, cx)),
            _ => None,
        }
    }

    fn list_can(&self, command: Command, cx: &App) -> Option<bool> {
        self.features.at(Place::Threads).map(|list| list.available(command, cx))
    }

    /// Whether the command runs now where the keys are, as a key would run it.
    fn works(&self, command: Command, window: &Window, cx: &App) -> bool {
        keys::works(command, &Seen { shell: self, window, cx, under_dialog: false })
    }

    /// In the view that answers the command, found where it was found to work, or the shell's own. As in the terminal,
    /// a command of the page run from the projects list gives the page the keys first, and one of the thread's run from
    /// a pane that lets it through gives the thread's pane the keys.
    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let keyed = self.keyed_pane(cx);
        let answers = Answers::of(command, keyed);
        let before = self.stack(cx);
        if before.leaves_the_list(command) {
            self.column = None;
        }
        if keys::returns_to_thread(command, keyed.map(|(_, keys)| keys)) {
            self.give_pane(Pane::Thread, cx);
        }
        if self.stack(cx) != before {
            self.give_keys(window, cx);
        }
        match owner_of(command) {
            Owner::Shell => self.run_own(command, window, cx),
            owner => {
                // A command of the list's that runs from the page shows the list, with the keys, first.
                if owner == Owner::List && entry_of(command).from_page && self.column != Some(Column::Threads) {
                    self.show_threads(window, cx);
                }
                if let Some(view) = answers.and_then(|answers| self.answered(answers, command, cx)) {
                    view.run(command, window, cx);
                }
            }
        }
    }

    fn run_own(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        match command {
            Command::Quit => _ = self.quit(window, cx),
            Command::ThreadsColumn => self.toggle(Column::Threads, window, cx),
            Command::Threads => self.show_threads(window, cx),
            Command::Back | Command::Forward => self.step(command, window, cx),
            command @ Command::Jump(_) => self.list_runs(command, window, cx),
            command if command.cycles() => self.list_runs(command, window, cx),
            // As the terminal's screen has it: the list takes the keys, and opens the menu on the page's thread.
            Command::ThreadActionsCurrent => {
                if self.column != Some(Column::Threads) {
                    self.show_threads(window, cx);
                }
                self.list_runs(command, window, cx);
            }
            Command::DetailsColumn => self.toggle(Column::Details, window, cx),
            Command::PreviousAgents => {
                if let Some(details) = self.features.at(Place::Details) {
                    details.run(command, window, cx);
                }
            }
            Command::Palette | Command::Keys => {
                if let Some(kind) = Self::shows(command) {
                    self.put_up(Opening::Plain(kind), window, cx);
                }
            }
            Command::Focus(toward) => self.focus(toward, window, cx),
            command if Self::runs_pane(command) => self.run_pane(command, window, cx),
            _ => {}
        }
    }

    /// The dialog a command of the shell's puts up: the palette, or the same dialog open on its keys.
    fn shows(command: Command) -> Option<DialogKind> {
        match command {
            Command::Palette => Some(DialogKind::Search),
            Command::Keys => Some(DialogKind::Keys),
            _ => None,
        }
    }

    /// Over everything, with the keys, where a view is that dialog. The palette is given every command as it stands
    /// under it, and the keys of what had them.
    fn put_up(&mut self, opening: Opening, window: &mut Window, cx: &mut Context<Self>) {
        let opening = match opening {
            Opening::Plain(kind @ DialogKind::Search) => {
                Opening::Palette(kind, self.offered(window, cx), self.here(cx))
            }
            Opening::Plain(kind @ DialogKind::Keys) => Opening::Palette(kind, Vec::new(), self.here(cx)),
            // A first launch's setup covers no dialog the user has opened.
            Opening::Welcome { first: true, .. } if self.dialog.is_some() => return,
            opening => opening,
        };
        let kind = opening.kind();
        if self.dialog_view(kind).is_none() {
            return;
        }
        if self.dialog != Some(kind) {
            self.put_away_dialog(window, cx);
        }
        let Some(dialog) = self.dialog_view(kind) else { return };
        dialog.opened(&opening, window, cx);
        self.dialog = Some(kind);
        self.welcoming = match opening {
            Opening::Welcome { first: true, .. } | Opening::ResumeSetup | Opening::Plain(DialogKind::Welcome) => true,
            Opening::Pairing(_) => crate::preferences::setup(cx) == Some(lithium_client::welcome::Setup::Welcome),
            _ => false,
        };
        self.give_keys(window, cx);
    }

    /// The dialog shown goes, hearing that it does.
    fn put_away_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.welcoming = false;
        if let Some(dialog) = self.dialog.take().and_then(|kind| self.dialog_view(kind)) {
            dialog.put_away(window, cx);
        }
    }

    /// Each command the palette lists, as it stands under the palette: those no part of the app does yet are left out.
    fn offered(&self, window: &Window, cx: &App) -> Vec<Offered> {
        let under = Seen { shell: self, window, cx, under_dialog: true };
        let bindings = keys::bindings(cx);
        let snapshot = Daemons::global(cx).snapshot();
        let titled = |at| snapshot.thread(at).map(|of| of.thread().title().into_owned());
        let thread = Showing::global(cx).page().thread();
        let page = thread.map_or_else(|| Some("New thread".to_owned()), titled);
        // As the terminal's search has it: a conversation's pane with the keys, and not under the projects list.
        let pane = under.stack().companion().and_then(|pane| Some((pane, under.pane(pane)?)));
        let covered = self.dialog.is_some_and(|kind| !matches!(kind, DialogKind::Search | DialogKind::Keys));
        let listed = COMMANDS.iter().filter(|entry| entry.listed && self.does(entry.command, window, cx).is_some());
        listed
            .map(|entry| {
                let command = entry.command;
                let answers = Answers::of(command, self.keyed_pane(cx));
                // A slash command's own reason is said by the box that would send it: a side chat's, in its pane.
                let speaks = match answers {
                    Some(Answers::Pane(pane)) => self.workspace.view(pane),
                    _ => self.features.owning(Owner::MessageBox),
                };
                let standing = Standing {
                    place: under.stack().place(),
                    covered: covered || under.list_asks(),
                    side_chat_lacks: pane.is_some_and(|(_, keys)| Reaches::of(keys).lacks(command)),
                    composer: under.context().composer,
                    reviews: keys::can_review(&under),
                    works: keys::works(command, &under),
                    own: speaks.and_then(|view| view.why_not(command, cx)),
                    thread: thread.is_some(),
                    reachable: Daemons::global(cx).link() == Link::Linked,
                };
                let unavailable = search::unavailable(command, &standing);
                let target = match answers {
                    _ if unavailable.is_some() => None,
                    Some(Answers::Pane(PaneOf::Child(at))) => titled(at),
                    Some(Answers::Pane(_)) => None,
                    _ if search::acts_on_page(command) => page.clone(),
                    _ => None,
                };
                Offered {
                    command,
                    title: match (self.answering(command, cx), command) {
                        (Some(owner), _) => owner.title(command, cx),
                        // The details column says whether the previous agents show.
                        (None, Command::PreviousAgents) => {
                            self.features.at(Place::Details).map_or(entry.title, |details| details.title(command, cx))
                        }
                        (None, _) => entry.title,
                    },
                    key: unavailable.is_none().then(|| keys::key_shown(&bindings, command, &under)).flatten(),
                    slash: lithium_client::slash::name(command),
                    target,
                    unavailable,
                }
            })
            .collect()
    }

    /// The keys of what has them, as the keys view lists them first: those of its own, which no command names.
    fn here(&self, cx: &App) -> KeysOrigin {
        let here = match self.stack(cx).keys() {
            Layer::Dialog(_) => Here::Bare,
            Layer::Column(Column::Threads) => Here::List,
            Layer::Column(Column::Details) => Here::Details,
            Layer::Page(PageLayer::Review) => Here::Review,
            Layer::Pane(_) | Layer::Page(_) => Here::Page,
        };
        let hints = self.keyed(cx).map(|feature| feature.hints(cx)).unwrap_or_default();
        KeysOrigin { heading: here.heading(), own: hints.into_iter().filter(|hint| hint.command.is_none()).collect() }
    }

    /// The projects list takes the keys, showing its column where it is hidden; with them, it gives them back.
    fn show_threads(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.column == Some(Column::Threads) {
            self.column = None;
        } else {
            if !self.frame.shows(Column::Threads) {
                self.frame.toggle(Column::Threads);
            }
            self.column = Some(Column::Threads);
        }
        self.give_keys(window, cx);
    }

    /// One of the shell's commands the projects list carries out, as it knows its rows.
    fn list_runs(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(list) = self.features.at(Place::Threads) {
            list.run(command, window, cx);
        }
    }

    /// A column hidden while it has the keys gives them back to the page.
    fn toggle(&mut self, column: Column, window: &mut Window, cx: &mut Context<Self>) {
        self.frame.toggle(column);
        if self.column == Some(column) && !self.frame.shows(column) {
            self.column = None;
        }
        self.give_keys(window, cx);
    }

    /// GPUI focuses what has the keys, so that what is typed goes there.
    fn give_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.keyed(cx).and_then(|feature| feature.focus(cx)).unwrap_or_else(|| self.own.clone());
        window.focus(&focus, cx);
        cx.notify();
    }

    /// A column, drawn as a cached view, so that it is drawn again only as it says it moved, and under it the projects
    /// column's keys while it has them, and its buttons.
    fn column(&self, column: Column, wide: Pixels, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let place = match column {
            Column::Threads => Place::Threads,
            Column::Details => Place::Details,
        };
        let view =
            self.features.at(place).map(|feature| feature.view.clone().cached(StyleRefinement::default().size_full()));
        let keys = (column == Column::Threads).then(|| self.column_keys(wide, window, cx)).flatten();
        let buttons = (column == Column::Threads).then(|| self.column_buttons(cx));
        div()
            .w(wide)
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(Look::global(cx).colors.surface)
            .child(div().flex_1().min_h_0().children(view))
            .children(keys)
            .children(buttons)
    }

    /// The projects column's buttons, under the view and so outside it: a click on one leaves the keys where they
    /// were, and what it opens gives them back there.
    fn column_buttons(&self, cx: &mut Context<Self>) -> Div {
        let buttons = BUTTONS.into_iter().enumerate().map(|(at, (name, command))| {
            let between = (at > 0).then(|| div().child(" · "));
            let button =
                div().id(name).cursor_pointer().child(name).on_click(cx.listener(move |shell, _, window, cx| {
                    if shell.works(command, window, cx) {
                        shell.run(command, window, cx);
                    }
                }));
            div().flex().children(between).child(button)
        });
        let colors = Look::global(cx).colors;
        div().flex_none().px(MARGIN).pb(MARGIN).flex().text_color(colors.muted).children(buttons)
    }

    /// The hairline between a column and the page, which drags the column wider or narrower. Its handle is wider than
    /// the line, so that it can be caught.
    fn divider(&self, column: Column, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let held = self.frame.dragging == Some(column);
        div().relative().w(HAIRLINE).h_full().flex_none().bg(if held { colors.accent } else { colors.border }).child(
            div()
                .id(match column {
                    Column::Threads => "threads-divider",
                    Column::Details => "details-divider",
                })
                .absolute()
                .top_0()
                .bottom_0()
                .left(-UNIT)
                .w(UNIT * 2. + HAIRLINE)
                .cursor(CursorStyle::ResizeLeftRight)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |shell, _, _, cx| {
                        shell.frame.dragging = Some(column);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                ),
        )
    }

    fn at(&self, place: Place) -> Option<AnyElement> {
        self.features.at(place).map(|feature| feature.view.clone().into_any_element())
    }

    /// The layer over everything: the confirmation asked, or else the dialog shown, over a scrim that dims what it
    /// covers and keeps the pointer from it.
    fn layer(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let shown: AnyElement = match self.confirmation(cx) {
            Some(confirmation) => confirmation.into_any_element(),
            None => self.dialog_view(self.dialog?)?.view.clone().into_any_element(),
        };
        let shown = self.with_keys(shown, window, cx);
        let colors = Look::global(cx).colors;
        let layer = div()
            .id("layer")
            .occlude()
            .absolute()
            .inset_0()
            .bg(colors.background.opacity(if self.welcoming { 1. } else { 0.45 }))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(96.))
            .when(self.covers(), |layer| layer.p_0().items_stretch())
            .child(shown);
        Some(deferred(layer).with_priority(1).into_any_element())
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.keep_focus(window, cx);
        let look = Look::global(cx);
        let (colors, sans) = (look.colors, look.sans.clone());
        let shared = self.frame.share(window.viewport_size().width, Self::panes_wanted(window, cx));
        let middle = div().flex_1().min_w_0().h_full().flex().flex_col().child(self.workspace(window, cx));
        let mut row = div().size_full().flex().flex_row();
        if shared.threads > px(0.) {
            row = row
                .child(self.column(Column::Threads, shared.threads, window, cx))
                .child(self.divider(Column::Threads, cx));
        }
        row = row.child(middle);
        if shared.details > px(0.) {
            row = row.child(self.divider(Column::Details, cx)).child(self.column(
                Column::Details,
                shared.details,
                window,
                cx,
            ));
        }
        div()
            .id("shell")
            .track_focus(&self.own)
            .size_full()
            .relative()
            .bg(colors.background)
            .text_color(colors.foreground)
            .font_family(sans)
            .text_size(TEXT)
            .when(self.frame.dragging.is_some(), |shell| shell.cursor(CursorStyle::ResizeLeftRight))
            .when_some(self.workspace.grip.as_ref().map(|grip| grip.cursor()), |shell, held| shell.cursor(held))
            .capture_key_up(cx.listener(|shell, event: &KeyUpEvent, _, _| {
                if shell.down.as_ref().is_some_and(|down| down.key == event.keystroke.key) {
                    shell.down = None;
                }
            }))
            .on_mouse_move(cx.listener(move |shell, event: &MouseMoveEvent, window, cx| {
                let held = event.pressed_button == Some(MouseButton::Left);
                shell.drag_divider(event.position, !held, window, cx);
                if shell.frame.dragging.is_none() {
                    return;
                }
                if event.pressed_button != Some(MouseButton::Left) {
                    shell.frame.dragging = None;
                } else {
                    shell.frame.drag_to(event.position.x, window.viewport_size().width);
                }
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|shell, event: &MouseUpEvent, window, cx| {
                    shell.drag_divider(event.position, true, window, cx);
                    if shell.frame.dragging.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .child(row)
            .children(self.layer(window, cx))
    }
}
