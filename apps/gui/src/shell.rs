//! The shell arranges the projects and details columns around the thread's panes ([`workspace`]). A dialog or
//! confirmation floats over them ([`layer`]), with the shortcut menu above it ([`leader`]). The shell tracks what
//! has focus, routes keys through the client library ([`routing`]) and acts on requests from views ([`asks`]).

mod asks;
mod confirming;
mod controls;
mod dividers;
mod layer;
mod leader;
mod navigation;
mod not_taken;
mod notified;
mod quitting;
mod reopening;
mod routing;
mod taking_over;
mod workspace;

use crate::Places;
use crate::daemons::{self, Daemons, Told};
use crate::feature::{Features, Heard, Opening, Place, Registered, Remark, Word};
use crate::features;
use crate::frame::{self, EDGE, Frame};
use crate::keys::{
    self, Answers, COMMANDS, Column, Command, CommandPlace, DialogKind, KeyContext, KeyResolution, Layer, Owner,
    PageLayer, Routed, Shown, Stack, entry_of,
};
use crate::look::{self, HAIRLINE, LINE, Look, TEXT, UNIT};
use crate::parts::{self, Icon, Lit};
use crate::preferences;
use crate::shown::{PaneOf, Showing};
use asks::Wanted;
use confirming::{Asker, Confirming};
use futures::channel::oneshot;
use gpui::{
    App, AppContext, Bounds, Context, CursorStyle, Div, EntityId, ExternalPaths, FocusHandle, InputPreference,
    InteractiveElement, IntoElement, KeyUpEvent, Keystroke, KeystrokeEvent, MouseButton, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, PlatformInput, Render, StyleRefinement, Styled, Subscription, WeakFocusHandle, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, size,
};
use lithium_client::agents::thread_title;
use lithium_client::daemons::Page;
use lithium_client::keys::{PaneKeys, Press, Reaches};
use lithium_client::launch::Request;
use lithium_client::listing::BUTTONS;
use lithium_client::local::SetUp;
use lithium_client::machine::ThreadAt;
use lithium_client::panes::Pane;
use lithium_client::search::{self, Here, KeysOrigin, Offered, Standing};
use navigation::Navigation;
use routing::{Hearing, Seen};
use std::path::Path;

/// How far down the window most dialogs, confirmations and the leader's list start.
const OVER_FROM: Pixels = px(104.);

/// Opens the window, on the machine named `on` where one is, and once the library has started, what `request` asks.
pub fn open(places: Places, on: Option<String>, request: Request, set_up: SetUp, cx: &mut App) {
    keys::start(places.state.as_deref(), cx);
    cx.set_global(Showing::default());
    let (settles, settled) = oneshot::channel();
    daemons::start(on, settled, cx);
    crate::notify::start(places.state.as_deref(), cx);
    let state = places.state.clone();
    let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(frame::title_bar()),
        window_min_size: Some(size(px(480.), px(320.))),
        ..crate::launcher::window(cx)
    };
    cx.open_window(options, move |window, cx| {
        let shell = cx.new(|cx| {
            let mut shell = Shell::new(state.as_deref(), request, settles, window, cx);
            shell.settle(set_up, window, cx);
            shell
        });
        cx.new(|cx| gpui_component::Root::new(shell, window, cx))
    })
    .detach_and_log_err(cx);
    // One window is the app, so closing it ends the app, on macOS too.
    cx.on_window_closed(|cx, _| cx.quit()).detach();
    cx.activate(true);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DialogLayout {
    Standard,
    Centered,
    /// On first launch the empty workspace stays out of view until setup ends.
    Welcome,
}

pub struct Shell {
    features: Features,
    frame: Frame,
    /// The dialog shown over everything.
    dialog: Option<DialogKind>,
    dialog_layout: DialogLayout,
    /// Consulting shortcuts or search leaves a dialog's edits and selection intact.
    under_palette: Option<(DialogKind, DialogLayout)>,
    /// The column with the keys, as Alt and an arrow or a click gives them.
    column: Option<Column>,
    /// The keys pressed since the leader, until one of them runs something.
    led: Option<leader::Led>,
    /// The key last pressed, until it is let go: GPUI tells the shell no key held down, so a press of it again is the
    /// key repeating.
    down: Option<Keystroke>,
    /// Asked by a view, over everything while the user decides.
    confirming: Option<Confirming>,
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
    /// Let go once the app is set up, which is when it looks for its daemon ([`taking_over`]).
    settles: Option<oneshot::Sender<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Shell {
    fn new(
        state: Option<&Path>,
        request: Request,
        settles: oneshot::Sender<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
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
            } else {
                shell.dismiss_leader(cx);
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
            dialog_layout: DialogLayout::Standard,
            under_palette: None,
            column: None,
            led: None,
            down: None,
            confirming: None,
            wanted: None,
            side_chat_wanted: None,
            then_new: None,
            navigation: Navigation::default(),
            own: cx.focus_handle(),
            focused: None,
            workspace: workspace::Workspace::new(state),
            launch: Some(request),
            settles: Some(settles),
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
        // The leader's list says what each key does as the app stands, which this may have moved.
        if self.led.is_some() {
            cx.notify();
        }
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
        let pane = match Showing::global(cx).panes().keys() {
            Pane::Companion(pane) => Some(pane),
            Pane::Thread => None,
        };
        Stack { dialog: self.dialog, column: self.column, pane, thread: self.features.open(cx) }
    }

    /// The view that hears the layer's keys.
    fn view_of(&self, layer: Layer<PaneOf>) -> Option<&Registered> {
        match layer {
            Layer::Dialog(kind) => self.dialog_view(kind),
            Layer::Column(Column::Threads) => self.features.at(Place::Threads),
            Layer::Column(Column::Details) => self.features.at(Place::Details),
            Layer::Pane(pane) => self.workspace.view(pane),
            Layer::Page(layer) => self.features.hearing(layer),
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
    /// then the leader and each key after it, and a key the platform says types a character, as AltGr does on many
    /// layouts, is typed. On a Mac the key of an item in the menu bar is the menu's, ahead of all of these.
    fn pressed(&mut self, event: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let keystroke = &event.keystroke;
        #[cfg(target_os = "macos")]
        if crate::menu::takes(keystroke) {
            return false;
        }
        let repeat = self.down.as_ref() == Some(keystroke);
        self.down = Some(keystroke.clone());
        if self.workspace.touched() {
            cx.notify();
        }
        if keystroke.key == "escape" && self.let_go(window, cx) {
            return true;
        }
        if self.confirming.is_some() {
            self.confirming_key(keystroke, repeat, window, cx);
            return true;
        }
        if self.led_key(keystroke, repeat, window, cx) || self.controls_key(keystroke, window, cx) {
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
        let own = |command| (self.owner(command, cx) == Owner::List).then(|| list.available(command, cx));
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

    /// The view that does the command where the keys are: the table's, which is the projects column for a command of a
    /// thread's while the column has the keys. The column also does the two of a project's that open Settings on it,
    /// since only it knows the row chosen, where the terminal's screen hands its Settings the project.
    fn owner(&self, command: Command, cx: &App) -> Owner {
        match command {
            Command::ProjectSettings | Command::AddToMachine => Owner::List,
            command => self.stack(cx).owner(command),
        }
    }

    /// As [`Shell::can`], but `None` where no part of the app does the command.
    fn does(&self, command: Command, window: &Window, cx: &App) -> Option<bool> {
        match self.owner(command, cx) {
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
        self.answered(Answers::of(self.owner(command, cx), command, self.keyed_pane(cx))?, command, cx)
    }

    /// Of the views the owner names, the first that can run it, where several do.
    fn answered(&self, answers: Answers<PaneOf>, command: Command, cx: &App) -> Option<&Registered> {
        match answers {
            Answers::Pane(pane) => self.workspace.view(pane),
            Answers::Owner => self.features.doing(self.owner(command, cx), command, cx),
        }
    }

    /// Whether each of the shell's own commands can run.
    fn shell_can(&self, command: Command, window: &Window, cx: &App) -> Option<bool> {
        // As the terminal's screen has it, nothing moves the page while its new thread starts.
        let starting = Daemons::global(cx).snapshot().new_thread().starting;
        match command {
            Command::Quit
            | Command::ThreadsColumn
            | Command::DetailsColumn
            | Command::GroupByStatus
            | Command::Leader
            | Command::GettingStarted => Some(true),
            Command::Threads => Some(self.column == Some(Column::Threads) || !starting),
            Command::Back | Command::Forward => Some(!starting && self.navigation.destination(command, cx).is_some()),
            // The list knows its rows, which these step among.
            Command::Jump(_) => self.list_can(command, cx).map(|can| !starting && can),
            command if command.cycles() => self.list_can(command, cx).map(|can| !starting && can),
            // Run again, each puts away what it shows, which the key that showed it does as the dialog hears it.
            Command::Palette | Command::Commands | Command::Keys => {
                let kind = if command == Command::Keys { DialogKind::Keys } else { DialogKind::Search };
                let seen = Seen { shell: self, window, cx };
                Some(self.dialog != Some(kind) || seen.opened_by(kind) != Some(command))
            }
            Command::Focus(toward) => Some(self.focus_to(toward, window, cx).is_some()),
            // The details column shows them, and says whether the page's thread has any.
            Command::PreviousAgents => self
                .features
                .at(Place::Details)
                .map(|details| self.frame.shows(Column::Details) && details.available(command, cx)),
            command => Some(self.pane_works(command, window, cx)),
        }
    }

    fn list_can(&self, command: Command, cx: &App) -> Option<bool> {
        self.features.at(Place::Threads).map(|list| list.available(command, cx))
    }

    /// Whether the command runs now where the keys are, as a key would run it.
    fn works(&self, command: Command, window: &Window, cx: &App) -> bool {
        keys::works(command, &Seen { shell: self, window, cx })
    }

    /// Whether the command runs now where a view asks for it: it was chosen in what the app draws, a button or a row,
    /// which addresses the app wherever the keys are, as the leader's lists do. So what works anywhere works from a
    /// terminal too, where its key pressed on its own would be the shell's.
    fn works_asked(&self, command: Command, window: &Window, cx: &App) -> bool {
        let seen = Seen { shell: self, window, cx };
        keys::led(command, &seen).unwrap_or_else(|| keys::works(command, &seen))
    }

    /// In the view that answers the command, found where it was found to work, or the shell's own. As in the terminal,
    /// a command of the page run from the projects list gives the page the keys first, and one of the thread's run from
    /// a pane that lets it through gives the thread's pane the keys.
    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let keyed = self.keyed_pane(cx);
        let owner = self.owner(command, cx);
        let answers = Answers::of(owner, command, keyed);
        let before = self.stack(cx);
        if before.leaves_the_list(command) {
            self.column = None;
        }
        if keys::returns_to_thread(owner, command, keyed.map(|(_, keys)| keys)) {
            self.give_pane(Pane::Thread, cx);
        }
        if self.stack(cx) != before {
            self.give_keys(window, cx);
        }
        match owner {
            Owner::Shell => self.run_own(command, window, cx),
            owner => {
                // Project renaming still takes place in the list.
                if owner == Owner::List && command == Command::RenameProject && self.column != Some(Column::Threads) {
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
            Command::DetailsColumn => self.toggle(Column::Details, window, cx),
            Command::GroupByStatus => self.switch_grouping(window, cx),
            Command::PreviousAgents => {
                if let Some(details) = self.features.at(Place::Details) {
                    details.run(command, window, cx);
                }
            }
            Command::Palette | Command::Commands | Command::Keys => self.show_palette(command, window, cx),
            Command::GettingStarted => cx.open_url(lithium_client::help::GETTING_STARTED),
            Command::Leader => {
                if let Some(leader) = keys::bindings(cx).leader() {
                    self.begin_leader(leader, true, window, cx);
                } else {
                    self.show_palette(Command::Keys, window, cx);
                }
            }
            Command::Focus(toward) => self.focus(toward, window, cx),
            command => self.run_pane(command, window, cx),
        }
    }

    /// The three searches share a view. Switching between them always uses the original context.
    fn show_palette(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.dialog, Some(DialogKind::Search | DialogKind::Keys | DialogKind::Help)) {
            self.put_away_dialog(window, cx);
        }
        let offered = if command == Command::Keys { Vec::new() } else { self.offered(window, cx) };
        self.put_up(Opening::Palette(command, offered, self.here(cx)), window, cx);
    }

    fn put_up(&mut self, opening: Opening, window: &mut Window, cx: &mut Context<Self>) {
        match opening {
            Opening::Plain(DialogKind::Search) => return self.show_palette(Command::Palette, window, cx),
            Opening::Plain(DialogKind::Keys) => return self.show_palette(Command::Keys, window, cx),
            // A first launch's setup covers no dialog the user has opened.
            Opening::Welcome { first: true, .. } if self.dialog.is_some() => return,
            _ => {}
        }
        let kind = opening.kind();
        if self.dialog_view(kind).is_none() {
            return;
        }
        if matches!(opening, Opening::Palette(..)) {
            self.under_palette = self.dialog.take().map(|kind| (kind, self.dialog_layout));
        } else if self.dialog != Some(kind) {
            self.dismiss_dialogs(window, cx);
        }
        let Some(dialog) = self.dialog_view(kind) else { return };
        dialog.opened(&opening, window, cx);
        self.dialog = Some(kind);
        self.dialog_layout = match opening {
            Opening::Palette(..)
            | Opening::ProjectMachine(_)
            | Opening::ProjectFolder { .. }
            | Opening::LocateFolder(_) => DialogLayout::Centered,
            Opening::Welcome { first: true, .. } | Opening::ResumeSetup | Opening::Plain(DialogKind::Welcome) => {
                DialogLayout::Welcome
            }
            Opening::Pairing(_) if crate::preferences::setup(cx) == Some(lithium_client::welcome::Setup::Welcome) => {
                DialogLayout::Welcome
            }
            _ => DialogLayout::Standard,
        };
        self.give_keys(window, cx);
    }

    /// The dialog shown goes, hearing that it does.
    fn put_away_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = self.dialog.take().and_then(|kind| self.dialog_view(kind)) {
            dialog.put_away(window, cx);
        }
        self.dialog_layout = DialogLayout::Standard;
        if let Some((kind, layout)) = self.under_palette.take() {
            self.dialog = Some(kind);
            self.dialog_layout = layout;
        }
    }

    fn dismiss_dialogs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while self.dialog.is_some() {
            self.put_away_dialog(window, cx);
        }
    }

    /// Why the command does nothing where the keys are, as search says under it and the leader's list says of a quiet
    /// row chosen: `None` where it works. `under` is the shell as it stands, or as it stands under the palette.
    fn why_not(&self, command: Command, under: &Seen, cx: &App) -> Option<String> {
        let owner = self.owner(command, cx);
        let answers = Answers::of(owner, command, self.keyed_pane(cx));
        // As the terminal's search has it: a conversation's pane with the keys, and not under the projects list.
        let pane = under.stack().companion().and_then(|pane| Some((pane, under.pane(pane)?)));
        let works = keys::works(command, under);
        let covered = self.dialog.is_some_and(|kind| !kind.handles(command) || !works);
        let (daemons, page) = (Daemons::global(cx), Showing::global(cx).page());
        let snapshot = daemons.snapshot();
        let follows = page.thread().is_none_or(|at| snapshot.thread(at).is_some_and(|of| of.follows()));
        // What does the command says its own reason, but of a slash command the box that would send it does: a side
        // chat's pane, for the one in it.
        let speaks = match answers {
            Some(Answers::Owner) if owner != Owner::List && lithium_client::slash::name(command).is_some() => {
                self.features.owning(Owner::MessageBox)
            }
            answers => answers.and_then(|answers| self.answered(answers, command, cx)),
        };
        let standing = Standing {
            place: under.stack().place(),
            covered: covered || under.list_asks(),
            side_chat_lacks: pane.is_some_and(|(_, keys)| Reaches::of(keys).lacks(command)),
            kept: owner != Owner::Pane && answers.is_none(),
            composer: under.context().composer,
            reviews: keys::can_review(under),
            works,
            own: speaks.and_then(|view| view.why_not(command, cx)),
            starting: snapshot.new_thread().starting,
            thread: page.thread().is_some(),
            reachable: daemons.reaches(page.machine()) && follows,
        };
        search::unavailable(command, &standing)
    }

    /// What the command is called now, as the view that does it where the keys are says it.
    fn command_title(&self, command: Command, cx: &App) -> &'static str {
        match (self.answering(command, cx), command) {
            (Some(owner), _) => owner.title(command, cx),
            // The details column says whether the previous agents show.
            (None, Command::PreviousAgents) => {
                let details = self.features.at(Place::Details);
                details.map_or(entry_of(command).title, |details| details.title(command, cx))
            }
            (None, _) => self.shell_title(command, cx),
        }
    }

    /// What one of the shell's own commands is called as the window stands.
    fn shell_title(&self, command: Command, cx: &App) -> &'static str {
        let open = Showing::global(cx).panes().companions();
        let terminals = open.iter().any(|pane| matches!(pane, PaneOf::Terminal(_)));
        match command {
            Command::GroupByStatus => preferences::threads_by(cx).switch_title(),
            command => {
                lithium_client::panes::title(command, self.stack(cx), terminals, |column| self.frame.shows(column))
            }
        }
    }

    /// Each command the palette lists, as it stands under the palette.
    fn offered(&self, window: &Window, cx: &App) -> Vec<Offered> {
        let under = Seen { shell: self, window, cx };
        let bindings = keys::bindings(cx);
        let snapshot = Daemons::global(cx).snapshot();
        let titled = |at| snapshot.thread(at).map(|of| thread_title(&of.thread()));
        let showing = Showing::global(cx);
        let named = |page: Page| page.thread().map_or_else(|| Some("New thread".to_owned()), titled);
        let listed = COMMANDS.iter().filter(|entry| entry.listed && self.does(entry.command, window, cx).is_some());
        listed
            .map(|entry| {
                let command = entry.command;
                let owner = self.owner(command, cx);
                let answers = Answers::of(owner, command, self.keyed_pane(cx));
                let unavailable = self.why_not(command, &under, cx);
                let target = match answers {
                    _ if unavailable.is_some() => None,
                    Some(Answers::Pane(PaneOf::Child(at))) => titled(at),
                    Some(Answers::Pane(_)) => None,
                    _ if self.dialog.is_some_and(|kind| kind.handles(command)) => {
                        self.answering(command, cx).and_then(|view| view.acts_on(command, cx))
                    }
                    // The row a command of the projects column acts on, as the terminal's search names it.
                    _ if owner == Owner::List => {
                        self.features.at(Place::Threads).and_then(|list| list.acts_on(command, cx))
                    }
                    // These two dialogs act on the chat the user is in, and the rest on the thread it is part of.
                    _ if matches!(command, Command::Rewind | Command::Fork) => named(showing.chat(cx)),
                    _ if search::acts_on_page(command) => named(showing.page()),
                    _ => None,
                };
                Offered {
                    command,
                    title: self.command_title(command, cx),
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
        let keyed = self.keyed(cx);
        let here = match self.stack(cx).keys() {
            Layer::Dialog(_) => Here::Bare,
            Layer::Column(Column::Threads) => Here::List,
            Layer::Column(Column::Details) => Here::Details,
            Layer::Page(PageLayer::Review) => Here::Review,
            Layer::Pane(_) => {
                keyed.and_then(|view| view.key_state(cx).pane).map_or(Here::Bare, |pane| Here::Pane(pane.kind))
            }
            Layer::Page(_) => Here::Page,
        };
        let hints = keyed.map(|feature| feature.hints(cx)).unwrap_or_default();
        KeysOrigin { heading: here.heading(), own: hints }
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

    /// Lists the threads by status, or by project again, and says so where the list does not show.
    fn switch_grouping(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let by = preferences::threads_by(cx).other();
        preferences::list_threads_by(by, cx);
        self.tell_all(Heard::Word(&Word::Preferences), window, cx);
        let shared = self.frame.share(window.viewport_size().width, Self::panes_wanted(window, cx));
        if shared.threads == px(0.) && self.column != Some(Column::Threads) {
            self.remark(Remark::done(by.said().to_owned()), window, cx);
        }
        cx.notify();
    }

    /// GPUI focuses what has the keys, so that what is typed goes there.
    fn give_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.keyed(cx).and_then(|feature| feature.focus(cx)).unwrap_or_else(|| self.own.clone());
        window.focus(&focus, cx);
        cx.notify();
    }

    /// The shell adds the margin, logo and buttons around the thread list. Details keeps its own margin.
    fn column(&self, column: Column, wide: Pixels, cx: &mut Context<Self>) -> Div {
        let place = match column {
            Column::Threads => Place::Threads,
            Column::Details => Place::Details,
        };
        let view =
            self.features.at(place).map(|feature| feature.view.clone().cached(StyleRefinement::default().size_full()));
        let threads = column == Column::Threads;
        let wordmark = threads.then(|| {
            let mark = parts::icon(Icon::Lithium, Look::global(cx).colors.foreground).size(px(26.));
            div()
                .flex_none()
                .h(look::HEAD)
                .pl(UNIT * 2.)
                .flex()
                .items_center()
                .gap(UNIT * 2.5)
                .child(mark)
                .child(look::heading("Lithium").text_size(look::HEADLINE).line_height(look::HEADLINE_LINE))
        });
        let buttons = threads.then(|| self.column_buttons(cx));
        div()
            .w(wide)
            .h_full()
            .flex_none()
            .when(threads, |column| column.p(px(EDGE)))
            .flex()
            .flex_col()
            .children(wordmark)
            .child(div().flex_1().min_h_0().children(view))
            .children(buttons)
    }

    /// The projects column's buttons, under the view and so outside it: a click on one leaves the keys where they
    /// were, and what it opens gives them back there. Each is a quiet row with its icon, filled as the open row of a
    /// list is while what it opened is up.
    fn column_buttons(&self, cx: &mut Context<Self>) -> Div {
        let colors = Look::global(cx).colors;
        let open = self.dialog.and_then(|kind| self.dialog_view(kind)).and_then(|view| view.key_state(cx).opened_by);
        let buttons = BUTTONS.into_iter().map(|(name, command)| {
            let drawn = match command {
                Command::Settings => Some(Icon::Settings),
                Command::Usage => Some(Icon::Usage),
                Command::Help => Some(Icon::Help),
                _ => None,
            };
            let (lit, ink) = match open == Some(command) {
                true => (Lit::Chosen, colors.foreground),
                false => (Lit::No, colors.muted),
            };
            parts::row(lit, cx)
                .id(name)
                .flex_none()
                .px(UNIT * 1.5)
                .gap(UNIT * 1.5)
                .text_size(look::SMALL)
                .text_color(ink)
                .cursor_pointer()
                .children(drawn.map(|drawn| parts::icon(drawn, ink)))
                .child(name)
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(cx.listener(move |shell, _, window, cx| {
                    if shell.works_asked(command, window, cx) {
                        shell.run(command, window, cx);
                    }
                }))
        });
        div().flex_none().flex().flex_wrap().gap(UNIT / 2.).children(buttons)
    }

    /// What drags a column wider or narrower: the gap between it and the panes, where nothing is drawn until it is
    /// held, and then a line in the accent. `seam` is where the column meets the panes' room.
    fn divider(&self, column: Column, seam: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let held = self.frame.dragging == Some(column);
        // The line lies on the column's side of the seam, clear of the pane's own edge.
        let line = held.then(|| {
            let line = div().absolute().top(px(EDGE)).bottom(px(EDGE)).w(HAIRLINE * 2.);
            let line = match column {
                Column::Threads => line.right(UNIT * 1.5),
                Column::Details => line.left(UNIT * 1.5),
            };
            line.bg(Look::global(cx).colors.accent)
        });
        div()
            .id(match column {
                Column::Threads => "threads-divider",
                Column::Details => "details-divider",
            })
            .absolute()
            .top_0()
            .bottom_0()
            .left(seam - UNIT)
            .w(UNIT * 2.)
            .cursor(CursorStyle::ResizeLeftRight)
            .children(line)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |shell, _, _, cx| {
                    shell.frame.dragging = Some(column);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.keep_focus(window, cx);
        let look = Look::global(cx);
        let (colors, base, sans) = (look.colors, look.tones.base, look.sans.clone());
        let width = window.viewport_size().width;
        let shared = self.frame.share(width, Self::panes_wanted(window, cx));
        let (left, wide) = shared.middle(width);
        let (threads, details) = (shared.threads > px(0.), shared.details > px(0.));
        // The panes' room is a margin in from the window's top and foot, and from its side where no column stands.
        let middle = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .py(px(EDGE))
            .when(!threads, |middle| middle.pl(px(EDGE)))
            .when(!details, |middle| middle.pr(px(EDGE)))
            .flex()
            .flex_col()
            .child(self.workspace(window, cx));
        let row = div()
            .size_full()
            .flex()
            .flex_row()
            .children(threads.then(|| self.column(Column::Threads, shared.threads, cx)))
            .child(middle)
            .children(details.then(|| self.column(Column::Details, shared.details, cx)));
        let dividers = [(threads, Column::Threads, left), (details, Column::Details, left + wide)]
            .into_iter()
            .filter(|(shows, ..)| *shows)
            .map(|(_, column, seam)| self.divider(column, seam, cx).into_any_element())
            .collect::<Vec<_>>();
        // macOS drags the window by the strip itself, and leaves a double click there to the app to hand back.
        let top = frame::top(window);
        let strip = (top > px(0.)).then(|| {
            div().id("top").flex_none().h(top).on_click(|click, window, _| {
                if click.click_count() == 2 {
                    window.titlebar_double_click();
                }
            })
        });
        div()
            .id("shell")
            .track_focus(&self.own)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(base)
            .text_color(colors.foreground)
            .font_family(sans)
            .font_weight(look::INTERFACE)
            .text_size(TEXT)
            .line_height(LINE)
            .when(self.frame.dragging.is_some(), |shell| shell.cursor(CursorStyle::ResizeLeftRight))
            .when_some(self.workspace.grip.as_ref().map(|grip| grip.cursor()), |shell, held| shell.cursor(held))
            .capture_key_up(cx.listener(|shell, event: &KeyUpEvent, _, _| {
                if shell.down.as_ref().is_some_and(|down| down.key == event.keystroke.key) {
                    shell.down = None;
                }
            }))
            // After a key, GPUI has nothing under the pointer take it until the pointer moves, and does not count
            // files dragged in from outside as the pointer moving, so files dropped after typing would reach nothing.
            // The first move of such a drag is told again as the pointer's own.
            .on_drag_move::<ExternalPaths>(|moved, window, cx| {
                if window.last_input_was_keyboard() {
                    let moved = PlatformInput::MouseMove(moved.event.clone());
                    window.defer(cx, move |window, cx| _ = window.dispatch_event(moved, cx));
                }
            })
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
            .capture_any_mouse_down(cx.listener(|shell, _, _, cx| {
                shell.clicked_while_led(cx);
                if shell.workspace.touched() {
                    cx.notify();
                }
            }))
            .children(strip)
            .child(div().flex_1().min_h_0().relative().child(row).children(dividers))
            .children(self.layer(window, cx))
            .children(self.led_list(window, cx))
    }
}
