//! The shell: what remains of the window when its views are taken out. It lays the frame out as the terminal
//! interface lays out its screen (the projects column on the left; the page, its activity line, its message box and
//! the keys line in the middle; the details column on the right; and a layer over everything for a dialog or a
//! confirmation), holds what the window shows, offers each key down the stack of what has the keys, runs its own
//! commands, and carries out what views ask, in [`asks`].

mod asks;

use crate::Places;
use crate::daemons::{self, Daemons, Link, Told};
use crate::feature::{Confirmation, Features, Heard, Opening, Place, Registered};
use crate::features;
use crate::focus::{Layer, Stack};
use crate::frame::{Column, Frame};
use crate::keys::{
    self, COMMANDS, Command, DialogKind, Hint, KeyContext, KeyResolution, Owner, PaneDirection, entry_of,
};
use crate::look::{self, HAIRLINE, LANE, LINE, Look, MARGIN, SMALL, TEXT, UNIT};
use crate::shown::Showing;
use asks::Wanted;
use gpui::{
    AnyElement, App, AppContext, Bounds, Context, CursorStyle, EntityId, FocusHandle, InteractiveElement, IntoElement,
    Keystroke, MouseButton, MouseMoveEvent, ParentElement, Pixels, Render, StyleRefinement, Styled, Subscription,
    TitlebarOptions, Window, WindowBounds, WindowOptions, deferred, div, prelude::*, px, size,
};
use lithium_client::daemons::Page;
use lithium_client::search::{self, Here, KeysOrigin, Offered, Standing};

pub fn open(places: Places, cx: &mut App) {
    keys::start(places.state.as_deref(), cx);
    cx.set_global(Showing::default());
    daemons::start(cx);
    let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions { title: Some("Lithium".into()), ..Default::default() }),
        app_id: Some("lithium-gui".to_owned()),
        window_min_size: Some(size(px(480.), px(320.))),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        let shell = cx.new(|cx| Shell::new(window, cx));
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
    stack: Stack,
    /// Asked by the view of this id, over everything while the user decides.
    confirming: Option<(EntityId, Confirmation)>,
    /// The thread the page is to show once the library holds it.
    wanted: Option<Wanted>,
    /// While the page's new thread starts: whether a new thread's page follows, rather than the thread it makes.
    then_new: Option<bool>,
    /// Focused while nothing that takes typing has the keys, so that keys still reach the window.
    own: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Shell {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut features = Features::default();
        features::register(&mut features, window, cx);
        let shell = cx.weak_entity();
        // Ahead of everything else that hears a key, so that the table's commands run before a field types the key.
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            let taken = shell.update(cx, |shell, cx| shell.pressed(&event.keystroke, window, cx)).unwrap_or(false);
            if taken {
                cx.stop_propagation();
            }
        });
        let appearance = cx.observe_window_appearance(window, |_, window, cx| look::appeared(window.appearance(), cx));
        let activation = cx.observe_window_activation(window, |_, window, cx| {
            if window.is_window_active() {
                keys::read_again(cx);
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
                subscriptions.push(cx.on_focus_in(&focus, window, move |shell, _, cx| shell.focused(id, cx)));
            }
        }
        let mut shell = Self {
            features,
            frame: Frame::default(),
            stack: Stack::default(),
            confirming: None,
            wanted: None,
            then_new: None,
            own: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        shell.give_keys(window, cx);
        shell
    }

    /// Every view hears it.
    fn tell_all(&self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        for feature in self.features.all() {
            feature.heard(heard, window, cx);
        }
    }

    fn told(&mut self, told: &Told, window: &mut Window, cx: &mut Context<Self>) {
        match told {
            Told::Link => {
                self.follow(cx);
                self.tell_all(Heard::Link, window, cx);
            }
            Told::Notice(notice) => {
                self.page_hears(notice, window, cx);
                self.tell_all(Heard::Notice(notice), window, cx);
            }
        }
    }

    /// The library follows what the window shows.
    fn follow(&self, cx: &App) {
        if let Some(client) = Daemons::global(cx).client() {
            client.show(Showing::global(cx).shown());
        }
    }

    /// The view that has the keys.
    fn keyed(&self) -> Option<&Registered> {
        match self.stack.keys() {
            Layer::Dialog(kind) => self.features.owning(Owner::Dialog(kind)),
            layer => layer.place().and_then(|place| self.features.at(place)),
        }
    }

    /// GPUI focused something in the view, as a click on it does: it has the keys.
    fn focused(&mut self, id: EntityId, cx: &mut Context<Self>) {
        let column = match self.features.get(id).and_then(|feature| feature.place) {
            Some(Place::Threads) => Some(Column::Threads),
            Some(Place::Details) => Some(Column::Details),
            Some(Place::Dialog) | None => return,
            Some(_) => None,
        };
        if self.stack.column != column {
            self.stack.column = column;
            cx.notify();
        }
    }

    /// A key goes to the table's commands where the keys are, and to the view that has the keys, in the order the
    /// stack says. One neither takes goes on to what GPUI has focused, which types it. A confirmation takes every key.
    fn pressed(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.confirming.is_some() {
            match keystroke.key.as_str() {
                "enter" => self.decided(true, window, cx),
                "escape" => self.decided(false, window, cx),
                _ => {}
            }
            return true;
        }
        let first = self.stack.hears_first();
        if first && self.keyed().is_some_and(|feature| feature.key(keystroke, window, cx)) {
            return true;
        }
        let resolved = match keys::press(keystroke) {
            Some(press) => {
                let context = self.key_context(cx);
                let stack = self.stack;
                keys::bindings(cx).pressed(
                    &press,
                    stack.place(),
                    |command| self.works(stack, command, window, cx),
                    &context,
                )
            }
            None => KeyResolution::Unbound,
        };
        match resolved {
            KeyResolution::Runs(command) => {
                self.run(command, window, cx);
                true
            }
            // Bound to a command that does nothing now, the key does nothing rather than what an unbound key would.
            KeyResolution::Idle => true,
            KeyResolution::Unbound => !first && self.keyed().is_some_and(|feature| feature.key(keystroke, window, cx)),
        }
    }

    /// What a rule's `when` in the keybindings file can name, as each view says it of itself.
    fn key_context(&self, cx: &App) -> KeyContext {
        let mut context =
            KeyContext { draft: matches!(Showing::global(cx).page(), Page::New(_)), ..KeyContext::default() };
        let keyed = self.keyed().map(|feature| feature.id);
        for feature in self.features.all() {
            feature.context(&mut context, keyed == Some(feature.id), cx);
        }
        context
    }

    /// `None` where the command's key does not reach it from `stack`, or no part of the app owns it yet; else whether
    /// it can run.
    fn works(&self, stack: Stack, command: Command, window: &Window, cx: &App) -> Option<bool> {
        if !stack.reaches(command) {
            return None;
        }
        match entry_of(command).owner {
            Owner::Shell => self.shell_can(stack, command, window),
            owner => self.features.owning(owner).map(|feature| feature.available(command, cx)),
        }
    }

    /// Whether each of the shell's own commands that is built can run.
    fn shell_can(&self, stack: Stack, command: Command, window: &Window) -> Option<bool> {
        match command {
            Command::ThreadsColumn | Command::DetailsColumn => Some(true),
            Command::Palette | Command::Keys => {
                let kind = Self::shows(command)?;
                self.features.owning(Owner::Dialog(kind)).map(|_| stack.dialog != Some(kind))
            }
            Command::Focus(toward @ (PaneDirection::Left | PaneDirection::Right)) => {
                Some(self.beside(stack, toward, window).is_some())
            }
            _ => None,
        }
    }

    /// In the view the table says owns the command, or the shell's own.
    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        match entry_of(command).owner {
            Owner::Shell => self.run_own(command, window, cx),
            owner => {
                if let Some(feature) = self.features.owning(owner) {
                    feature.run(command, window, cx);
                }
            }
        }
    }

    fn run_own(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        match command {
            Command::ThreadsColumn => self.toggle(Column::Threads, window, cx),
            Command::DetailsColumn => self.toggle(Column::Details, window, cx),
            Command::Palette | Command::Keys => {
                if let Some(kind) = Self::shows(command) {
                    self.put_up(Opening::Plain(kind), window, cx);
                }
            }
            Command::Focus(toward) => {
                if let Some(column) = self.beside(self.stack, toward, window) {
                    self.stack.column = column;
                    self.give_keys(window, cx);
                }
            }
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
            opening => opening,
        };
        let kind = opening.kind();
        let Some(dialog) = self.features.owning(Owner::Dialog(kind)) else { return };
        dialog.opened(&opening, window, cx);
        self.stack.dialog = Some(kind);
        self.give_keys(window, cx);
    }

    /// Each command the palette lists, as it stands under the palette: those no part of the app does yet are left out.
    fn offered(&self, window: &Window, cx: &App) -> Vec<Offered> {
        let under = Stack { dialog: None, ..self.stack };
        let works = |command| self.works(under, command, window, cx) == Some(true);
        let snapshot = Daemons::global(cx).snapshot();
        let thread = Showing::global(cx).page().thread();
        let target = match thread.and_then(|at| snapshot.thread(at)) {
            Some(of) => of.thread().title().into_owned(),
            None => "New thread".to_owned(),
        };
        let standing = |works| Standing {
            place: under.place(),
            covered: self.stack.dialog.is_some_and(|kind| !matches!(kind, DialogKind::Search | DialogKind::Keys)),
            side_chat_lacks: false,
            composer: under.keys() == Layer::MessageBox,
            reviews: true,
            works,
            own: None,
            thread: thread.is_some(),
            reachable: Daemons::global(cx).link() == Link::Linked,
        };
        let listed = COMMANDS.iter().filter(|entry| entry.listed);
        listed
            .filter_map(|entry| {
                let command = entry.command;
                let unavailable = search::unavailable(command, &standing(self.works(under, command, window, cx)?));
                Some(Offered {
                    command,
                    title: match self.features.owning(entry.owner) {
                        Some(owner) => owner.title(command, cx),
                        None => entry.title,
                    },
                    key: unavailable.is_none().then(|| keys::bindings(cx).key_of(command, works)).flatten(),
                    slash: lithium_client::slash::name(command),
                    target: (unavailable.is_none() && search::acts_on_page(command)).then(|| target.clone()),
                    unavailable,
                })
            })
            .collect()
    }

    /// The keys of what has them, as the keys view lists them first: those of its own, which no command names.
    fn here(&self, cx: &App) -> KeysOrigin {
        let here = match self.stack.keys() {
            Layer::Dialog(_) => Here::Bare,
            Layer::Column(Column::Threads) => Here::List,
            Layer::Column(Column::Details) => Here::Details,
            Layer::MessageBox | Layer::Page => Here::Page,
        };
        let hints = self.keyed().map(|feature| feature.hints(cx)).unwrap_or_default();
        KeysOrigin { heading: here.heading(), own: hints.into_iter().filter(|hint| hint.command.is_none()).collect() }
    }

    /// What has the keys after Alt and that arrow: the column on that side of the page, or the page from a column.
    /// `None` where nothing shows on that side.
    fn beside(&self, stack: Stack, toward: PaneDirection, window: &Window) -> Option<Option<Column>> {
        let shared = self.frame.share(window.viewport_size().width);
        let shows = |column| match column {
            Column::Threads => shared.threads > px(0.),
            Column::Details => shared.details > px(0.),
        };
        match (stack.column, toward) {
            (None, PaneDirection::Left) => shows(Column::Threads).then_some(Some(Column::Threads)),
            (None, PaneDirection::Right) => shows(Column::Details).then_some(Some(Column::Details)),
            (Some(Column::Threads), PaneDirection::Right) | (Some(Column::Details), PaneDirection::Left) => Some(None),
            _ => None,
        }
    }

    /// A column hidden while it has the keys gives them back to the page.
    fn toggle(&mut self, column: Column, window: &mut Window, cx: &mut Context<Self>) {
        self.frame.toggle(column);
        if self.stack.column == Some(column) && !self.frame.shows(column) {
            self.stack.column = None;
        }
        self.give_keys(window, cx);
    }

    /// GPUI focuses what has the keys, so that what is typed goes there.
    fn give_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.keyed().and_then(|feature| feature.focus(cx)).unwrap_or_else(|| self.own.clone());
        window.focus(&focus, cx);
        cx.notify();
    }

    /// The user went on with the confirmation, or backed out.
    fn decided(&mut self, go_on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((by, _)) = self.confirming.take() else { return };
        if go_on && let Some(asker) = self.features.get(by) {
            asker.heard(Heard::Confirmed, window, cx);
        }
        cx.notify();
    }

    /// A column, drawn as a cached view, so that it is drawn again only as it says it moved.
    fn column(&self, column: Column, wide: Pixels, cx: &App) -> impl IntoElement {
        let place = match column {
            Column::Threads => Place::Threads,
            Column::Details => Place::Details,
        };
        let view =
            self.features.at(place).map(|feature| feature.view.clone().cached(StyleRefinement::default().size_full()));
        div().w(wide).h_full().flex_none().bg(Look::global(cx).colors.surface).children(view)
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

    /// The keys of what has the keys, at the foot of the page, each as the view names it: the key, in the monospace
    /// face, and what it does. A click on the hint of a command runs it, as its key would.
    fn keys_line(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::global(cx);
        let (colors, mono) = (look.colors, look.mono.clone());
        let hints = match &self.confirming {
            Some(_) => vec![Hint::own("esc", "back"), Hint::own("enter", "go on")],
            None => self.keyed().map(|feature| feature.hints(cx)).unwrap_or_default(),
        };
        let named = hints.into_iter().enumerate().map(|(at, hint)| {
            let key = div().font_family(mono.clone()).text_color(colors.foreground).child(hint.key.to_string());
            let part = div().id(("hint", at)).flex().gap(UNIT).child(key).child(hint.does);
            match hint.command {
                Some(command) => part.cursor_pointer().on_click(cx.listener(move |shell, _, window, cx| {
                    if shell.works(shell.stack, command, window, cx) == Some(true) {
                        shell.run(command, window, cx);
                    }
                })),
                None => part,
            }
        });
        let line = div()
            .w_full()
            .max_w(LANE)
            .h(LINE)
            .flex()
            .gap(UNIT * 4.)
            .text_size(SMALL)
            .text_color(colors.muted)
            .children(named);
        div().w_full().flex().justify_center().px(MARGIN * 2.).pb(MARGIN).child(line)
    }

    /// The layer over everything: the confirmation asked, or else the dialog shown, over a scrim that dims what it
    /// covers and keeps the pointer from it.
    fn layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let shown: AnyElement = match &self.confirming {
            Some((_, confirmation)) => self.confirmation(confirmation, cx).into_any_element(),
            None => self.features.owning(Owner::Dialog(self.stack.dialog?))?.view.clone().into_any_element(),
        };
        let colors = Look::global(cx).colors;
        let layer = div()
            .id("layer")
            .occlude()
            .absolute()
            .inset_0()
            .bg(colors.background.opacity(0.45))
            .flex()
            .justify_center()
            .pt(px(96.))
            .child(shown);
        Some(deferred(layer).with_priority(1).into_any_element())
    }

    /// The question, what going on costs, and a button for each way out, as T3 Code's confirm dialog asks.
    fn confirmation(&self, confirmation: &Confirmation, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let button = |id: &'static str, word: String, go_on: bool| {
            div()
                .id(id)
                .px(UNIT * 3.)
                .py(UNIT)
                .border(HAIRLINE)
                .border_color(if go_on { colors.accent } else { colors.border })
                .cursor_pointer()
                .child(word)
                .on_click(cx.listener(move |shell, _, window, cx| shell.decided(go_on, window, cx)))
        };
        div()
            .w(px(440.))
            .p(MARGIN)
            .flex()
            .flex_col()
            .gap(UNIT * 2.)
            .bg(colors.surface)
            .border(HAIRLINE)
            .border_color(colors.border)
            .child(look::heading(confirmation.question.clone()))
            .child(look::note(confirmation.says.clone(), cx))
            .child(
                div()
                    .pt(UNIT * 2.)
                    .flex()
                    .justify_end()
                    .gap(UNIT * 2.)
                    .child(button("back", "Cancel".to_owned(), false))
                    .child(button("go-on", confirmation.go_on.clone(), true)),
            )
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = Look::global(cx);
        let (colors, sans) = (look.colors, look.sans.clone());
        let shared = self.frame.share(window.viewport_size().width);
        let page =
            self.features.at(Place::Page).map(|page| page.view.clone().cached(StyleRefinement::default().size_full()));
        let middle = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().children(page))
            .children(self.at(Place::Activity))
            .children(self.at(Place::MessageBox))
            .child(self.keys_line(cx));
        let mut row = div().size_full().flex().flex_row();
        if shared.threads > px(0.) {
            row = row.child(self.column(Column::Threads, shared.threads, cx)).child(self.divider(Column::Threads, cx));
        }
        row = row.child(middle);
        if shared.details > px(0.) {
            row = row.child(self.divider(Column::Details, cx)).child(self.column(Column::Details, shared.details, cx));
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
            .on_mouse_move(cx.listener(move |shell, event: &MouseMoveEvent, window, cx| {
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
                cx.listener(|shell, _, _, cx| {
                    if shell.frame.dragging.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .child(row)
            .children(self.layer(cx))
    }
}
