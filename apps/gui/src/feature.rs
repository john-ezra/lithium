//! What a feature is, and what it may ask of the shell.
//!
//! Each region, dialog and pane of the window is one feature: a module under [`crate::features`] that owns its view
//! and its state. A feature is a GPUI entity that implements [`Feature`]: it says where it shows ([`Feature::PLACE`])
//! and which owners of the shared command table it is ([`Feature::OWNERS`]), draws itself ([`gpui::Render`]), says
//! which of its commands can run now ([`Feature::available`]), runs them ([`Feature::run`]), takes the keys no command
//! took while it has the keys ([`Feature::key`]), names those keys for the keys line ([`Feature::hints`]), and redraws
//! itself with `cx.notify()` when what it draws from moves. It hears every notice of the daemons' once the snapshot
//! holds what it tells ([`Feature::heard`]), the answers to what it sent among them, and the window is drawn again after
//! each. A dialog is told which of its kinds it is put up as ([`Feature::opened`]). Adding one is a new module and one
//! line in [`crate::features::register`].
//!
//! A feature never reaches past itself. What it wants of the shell around it, such as putting up a dialog or taking
//! the keys, it emits as an [`Ask`]; GPUI delivers it once the feature has returned, and the shell carries it out.
//! What it knows of the daemons it reads from [`crate::daemons::Daemons`]'s snapshot, and it sends through its client.

use crate::keys::{Command, DialogKind, Hint, Owner};
use gpui::{
    AnyView, App, AppContext, Context, Entity, EventEmitter, FocusHandle, Keystroke, Render, Subscription, Window,
};
use lithium_client::client::Notice;
use std::any::TypeId;

/// Where the shell shows a feature. Each place but [`Place::Dialog`] holds one feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// The projects and their threads, in the column on the left.
    Threads,
    /// The thread's own page in the middle: its bar and its conversation.
    Page,
    /// The fixed line under the conversation that says what the agent is doing.
    Activity,
    MessageBox,
    /// The column on the right.
    Details,
    /// The layer over everything, which shows one dialog at a time, the palette and confirmations among them.
    #[expect(dead_code, reason = "the first dialog comes with a later slice")]
    Dialog,
}

/// What a feature asks of the shell. Asked by `cx.emit(ask)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    /// Show the dialog of this kind over everything, with the keys.
    #[expect(dead_code, reason = "the first feature to put up a dialog comes with a later slice")]
    PutUp(DialogKind),
    /// The feature asking has the keys, as a click on it gives them.
    TakeKeys,
    /// The feature asking gives the keys up: a dialog goes, and a column gives them back to the page.
    Leave,
}

pub trait Feature: Render + EventEmitter<Ask> + Sized + 'static {
    const PLACE: Place;
    /// The owners the shared table names for the feature's commands. A dialog owns each of its kinds, by which it is
    /// put up: the palette is both [`DialogKind::Search`] and [`DialogKind::Keys`], as in the terminal.
    const OWNERS: &[Owner] = &[];

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self;

    /// Asked only of the commands the shared table says the feature owns.
    fn available(&self, _command: Command, _cx: &App) -> bool {
        false
    }

    fn run(&mut self, _command: Command, _window: &mut Window, _cx: &mut Context<Self>) {}

    /// A key the table's commands did not take, while the feature has the keys. Says whether it took it; one it does
    /// not take goes on to what is focused in it, so that it is typed.
    fn key(&mut self, _keystroke: &Keystroke, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        false
    }

    /// The keys it names while it has the keys, the most useful first, for the keys line at the foot of the page.
    fn hints(&self, _cx: &App) -> Vec<Hint> {
        Vec::new()
    }

    /// What GPUI focuses while the feature has the keys, so that what is typed reaches it.
    fn focus(&self, _cx: &App) -> Option<FocusHandle> {
        None
    }

    /// A dialog is put up as this kind, which it owns. It starts afresh here.
    fn opened(&mut self, _kind: DialogKind, _window: &mut Window, _cx: &mut Context<Self>) {}

    /// Every notice goes to every feature, which takes what concerns it: the answers under its own tickets, and what
    /// moved of the threads and parts it draws.
    fn heard(&mut self, _notice: &Notice, _window: &mut Window, _cx: &mut Context<Self>) {}
}

/// A feature as the shell holds it, whatever its type.
pub struct Registered {
    pub place: Place,
    pub owners: &'static [Owner],
    pub id: TypeId,
    pub view: AnyView,
    held: Box<dyn Held>,
    _asks: Subscription,
}

/// The shell carries out a feature's asks, told which feature asked.
pub trait Asked: Sized + 'static {
    fn asked(&mut self, by: TypeId, ask: Ask, window: &mut Window, cx: &mut Context<Self>);
}

/// [`Feature`]'s methods, callable on a feature of any type.
trait Held {
    fn available(&self, command: Command, cx: &App) -> bool;
    fn run(&self, command: Command, window: &mut Window, cx: &mut App);
    fn key(&self, keystroke: &Keystroke, window: &mut Window, cx: &mut App) -> bool;
    fn hints(&self, cx: &App) -> Vec<Hint>;
    fn focus(&self, cx: &App) -> Option<FocusHandle>;
    fn opened(&self, kind: DialogKind, window: &mut Window, cx: &mut App);
    fn heard(&self, notice: &Notice, window: &mut Window, cx: &mut App);
}

impl<F: Feature> Held for Entity<F> {
    fn available(&self, command: Command, cx: &App) -> bool {
        self.read(cx).available(command, cx)
    }

    fn run(&self, command: Command, window: &mut Window, cx: &mut App) {
        self.update(cx, |feature, cx| feature.run(command, window, cx));
    }

    fn key(&self, keystroke: &Keystroke, window: &mut Window, cx: &mut App) -> bool {
        self.update(cx, |feature, cx| feature.key(keystroke, window, cx))
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        self.read(cx).hints(cx)
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        self.read(cx).focus(cx)
    }

    fn opened(&self, kind: DialogKind, window: &mut Window, cx: &mut App) {
        self.update(cx, |feature, cx| feature.opened(kind, window, cx));
    }

    fn heard(&self, notice: &Notice, window: &mut Window, cx: &mut App) {
        self.update(cx, |feature, cx| feature.heard(notice, window, cx));
    }
}

impl Registered {
    pub fn available(&self, command: Command, cx: &App) -> bool {
        self.held.available(command, cx)
    }

    pub fn run(&self, command: Command, window: &mut Window, cx: &mut App) {
        self.held.run(command, window, cx);
    }

    pub fn key(&self, keystroke: &Keystroke, window: &mut Window, cx: &mut App) -> bool {
        self.held.key(keystroke, window, cx)
    }

    pub fn hints(&self, cx: &App) -> Vec<Hint> {
        self.held.hints(cx)
    }

    pub fn focus(&self, cx: &App) -> Option<FocusHandle> {
        self.held.focus(cx)
    }

    pub fn opened(&self, kind: DialogKind, window: &mut Window, cx: &mut App) {
        self.held.opened(kind, window, cx);
    }

    pub fn heard(&self, notice: &Notice, window: &mut Window, cx: &mut App) {
        self.held.heard(notice, window, cx);
    }
}

/// Every feature there is, in the order registered.
#[derive(Default)]
pub struct Features {
    all: Vec<Registered>,
}

impl Features {
    /// Makes the feature, and has the shell hear what it asks.
    pub fn add<F: Feature, S: Asked>(&mut self, window: &mut Window, cx: &mut Context<S>) {
        let entity = cx.new(|cx| F::new(window, cx));
        let id = TypeId::of::<F>();
        let asks = cx.subscribe_in(&entity, window, move |shell: &mut S, _, ask: &Ask, window, cx| {
            shell.asked(id, *ask, window, cx);
        });
        self.all.push(Registered {
            place: F::PLACE,
            owners: F::OWNERS,
            id,
            view: entity.clone().into(),
            held: Box::new(entity),
            _asks: asks,
        });
    }

    /// The one feature shown at a place, where one is registered.
    pub fn at(&self, place: Place) -> Option<&Registered> {
        self.all.iter().find(|feature| feature.place == place)
    }

    pub fn all(&self) -> impl Iterator<Item = &Registered> {
        self.all.iter()
    }

    pub fn get(&self, id: TypeId) -> Option<&Registered> {
        self.all.iter().find(|feature| feature.id == id)
    }

    /// The feature the table names by this owner. A command of the pane's goes to the pane with the keys, and of the
    /// shell's to the shell, so neither is found here.
    pub fn owning(&self, owner: Owner) -> Option<&Registered> {
        self.all.iter().find(|feature| feature.owners.contains(&owner))
    }
}
