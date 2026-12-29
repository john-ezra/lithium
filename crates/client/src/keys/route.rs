//! Where a press goes: down the layers that can have the keys, each layer hearing it once after the table's commands it
//! lets through, until a command runs, a layer takes it, or it goes on to be typed. An app says what is up and whether
//! a command's owner can run it, and carries out what its layers hear; the order and the rules are all here.

use super::focus::{Ahead, Column, Layer, PageLayer, PaneKeys, Reaches, Stack, runs_over_the_list};
use super::key::{Key, KeyCode, Modifiers, Press, Shortcut};
use super::table::{Command, CommandEntry, CommandPlace, DialogKind, Owner, Reach, entry_of};
use super::{KeyContext, KeyResolution, Keys};

/// What an app says of what it shows, asked as it stands at the moment of asking: a layer hearing a key can change it.
pub trait Shown<P> {
    fn stack(&self) -> Stack<P>;

    /// Whether the feature the table says owns the command can run it now. [`works`] adds what the stack decides.
    fn available(&self, command: Command) -> bool;

    fn context(&self) -> KeyContext;

    /// `None` for one no longer shown.
    fn pane(&self, _pane: P) -> Option<PaneKeys> {
        None
    }

    /// The command whose key shows the dialog, which puts it away when pressed again.
    fn opened_by(&self, _dialog: DialogKind) -> Option<Command> {
        None
    }

    /// Whether the projects list asks the user something, which keeps every key but those that run over it.
    fn list_asks(&self) -> bool {
        false
    }

    /// Whether a row of the details is marked, without which the column hears no key.
    fn details_marked(&self) -> bool {
        true
    }
}

/// An app hearing what the walk offers it.
pub trait Hears<P>: Shown<P> {
    /// The layer's own use of the key, as its feature has it: whether it took it. `runs` is the command the key runs
    /// for the layer to act on: for a dialog, the one that showed it, which puts it away; for the projects list, a
    /// command of another feature's, which the list runs itself.
    fn hear(&mut self, layer: Layer<P>, runs: Option<Command>) -> bool;

    /// The column gives the keys back to what it covers.
    fn reveal(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Routed {
    /// The command runs, the press taken.
    Run(Command),
    /// A layer took the press, or it does nothing: it goes no further.
    Taken,
    /// It goes on to what has the toolkit's focus, which types it.
    Passed,
}

/// Whether the command can run now where the keys are: as its owner says, but for what the stack rules out.
pub fn works<P: Copy + PartialEq>(command: Command, shown: &impl Shown<P>) -> bool {
    let entry = entry_of(command);
    if command == Command::Review && !can_review(shown) {
        return false;
    }
    let terminal = terminal(shown);
    // The terminal's keys are its shell's, even those run before the pane with the keys hears them.
    if command == Command::Quit
        && let Some(terminal) = terminal
    {
        return !terminal.running;
    }
    if Ahead::Anywhere.holds(entry) && terminal.is_some() && !entry.reach.holds(Reach::TERMINAL) {
        return false;
    }
    shown.available(command)
}

/// Whether a request waiting can be reviewed from where the keys are: the message box, or a conversation's pane. Never
/// while the conversation is choosing, as among its steps, finding, or showing its menu: on the page those hold the keys
/// over the message box, and a pane says so by what is open over it.
pub fn can_review<P: Copy + PartialEq>(shown: &impl Shown<P>) -> bool {
    match shown.stack().keys() {
        Layer::Page(PageLayer::MessageBox) => true,
        Layer::Pane(pane) => {
            shown.pane(pane).is_some_and(|pane| pane.kind.meets(Reach::CONVERSATIONS) && pane.over.is_none())
        }
        _ => false,
    }
}

/// The terminal with the keys, if one has them.
fn terminal<P: Copy + PartialEq>(shown: &impl Shown<P>) -> Option<PaneKeys> {
    shown.pane(shown.stack().companion()?).filter(|pane| pane.kind == Reach::TERMINAL)
}

/// Whether the press goes no further for being Enter held down outside a terminal: a review it answered can give the
/// message box back before the repeats end.
pub fn held_enter<P: Copy + PartialEq>(press: &Press, shown: &impl Shown<P>) -> bool {
    press.repeat && press.is(Key::new(KeyCode::Enter, Modifiers::NONE)) && terminal(shown).is_none()
}

/// Offers the press down what has the keys, top first.
pub fn route<P: Copy + PartialEq>(keys: &Keys, press: &Press, app: &mut impl Hears<P>) -> Routed {
    if held_enter(press, app) {
        return Routed::Taken;
    }
    for (layer, ahead) in app.stack().walk() {
        for ahead in ahead {
            match resolve(keys, press, app, |entry| ahead.holds(entry)) {
                KeyResolution::Runs(command) => return run(command, press),
                KeyResolution::Idle if ahead.stops_idle() => return Routed::Taken,
                _ => {}
            }
        }
        if let Some(routed) = offer(keys, press, app, layer) {
            return routed;
        }
    }
    Routed::Passed
}

/// What the layer does with the press, or `None` where it goes on to the layer beneath.
fn offer<P: Copy + PartialEq>(keys: &Keys, press: &Press, app: &mut impl Hears<P>, layer: Layer<P>) -> Option<Routed> {
    let heard = |took| if took { Routed::Taken } else { Routed::Passed };
    match layer {
        Layer::Dialog(kind) => {
            // The key that showed the dialog puts it away, whether or not the command would work now.
            let back = app.opened_by(kind).filter(|by| {
                let shown_by = |command| (command == *by).then_some(true);
                keys.pressed(press, app.stack().place(), shown_by, &app.context()) == KeyResolution::Runs(*by)
            });
            Some(heard(app.hear(layer, back)))
        }
        Layer::Column(Column::Threads) => Some(list(keys, press, app)),
        Layer::Column(Column::Details) => {
            if !app.details_marked() {
                app.reveal();
                return None;
            }
            // A modifier pressed alone, which some terminals tell of, comes before the key it is held for.
            if matches!(press.code, KeyCode::Other(_)) {
                return Some(Routed::Taken);
            }
            match resolve(keys, press, app, |entry| entry.reach.holds(Reach::DETAILS)) {
                KeyResolution::Runs(command) => return Some(run(command, press)),
                KeyResolution::Idle => return Some(Routed::Taken),
                KeyResolution::Unbound => {}
            }
            if app.hear(layer, None) {
                return Some(Routed::Taken);
            }
            app.reveal();
            None
        }
        Layer::Pane(pane) => {
            let Some(keys_of) = app.pane(pane) else { return Some(Routed::Passed) };
            let reaches = Reaches::of(keys_of);
            match resolve(keys, press, app, |entry| reaches.pane(entry.command)) {
                KeyResolution::Runs(command) => return Some(run(command, press)),
                // A move with nowhere to go is not the pane's key either, which in the terminal would be its shell's.
                KeyResolution::Idle if moves(keys, press, app) => return Some(Routed::Taken),
                _ => {}
            }
            if app.hear(layer, None) {
                return Some(Routed::Taken);
            }
            if keys_of.holds_keys {
                return Some(Routed::Passed);
            }
            Some(match resolve(keys, press, app, |entry| reaches.thread(entry.command)) {
                KeyResolution::Runs(command) => run(command, press),
                _ => Routed::Passed,
            })
        }
        Layer::Page(page) => match app.hear(layer, None) {
            true => Some(Routed::Taken),
            false => page.holds_keys().then_some(Routed::Passed),
        },
    }
}

/// The projects list: a command that runs over it, or gives the page back the keys, runs before it hears the key, but
/// while it asks something it keeps those that would give the page back.
fn list<P: Copy + PartialEq>(keys: &Keys, press: &Press, app: &mut impl Hears<P>) -> Routed {
    let asks = app.list_asks();
    let stack = app.stack();
    let place = stack.place();
    let stays = |command| Some(works(command, app) && !(asks && stack.leaves_the_list(command)));
    if let KeyResolution::Runs(command) = keys.pressed(press, place, stays, &app.context())
        && (runs_over_the_list(entry_of(command)) || stack.leaves_the_list(command))
    {
        return run(command, press);
    }
    let elsewhere = for_the_list(keys, press, app);
    if app.hear(Layer::Column(Column::Threads), elsewhere) { Routed::Taken } else { Routed::Passed }
}

/// The command of a feature other than the list's that the press runs, which the projects list runs itself as it hears
/// the key, a click on its row included.
pub fn for_the_list<P: Copy + PartialEq>(keys: &Keys, press: &Press, shown: &impl Shown<P>) -> Option<Command> {
    let theirs =
        |command| (entry_of(command).owner_in(CommandPlace::List) != Owner::List).then(|| works(command, shown));
    match keys.pressed(press, shown.stack().place(), theirs, &shown.context()) {
        KeyResolution::Runs(command) => Some(command),
        KeyResolution::Idle | KeyResolution::Unbound => None,
    }
}

/// The key a palette or a keys view names for the command: the latest that a press would run it with where the keys
/// are now.
pub fn key_shown<P: Copy + PartialEq>(keys: &Keys, command: Command, shown: &impl Shown<P>) -> Option<String> {
    keys.effective(command, |key| key_runs(keys, key, command, shown)).map(|key| keys.label(key))
}

/// Whether this particular binding reaches the command, even if it has another, preferred shortcut.
pub fn key_runs<P: Copy + PartialEq>(keys: &Keys, key: Shortcut, command: Command, shown: &impl Shown<P>) -> bool {
    let stack = shown.stack();
    let is = |pressed: KeyResolution| pressed == KeyResolution::Runs(command);
    let key = match key {
        Shortcut::Key(key) => key,
        // The leader explicitly addresses the app. A shell or an editor keeps its direct keys.
        Shortcut::Led(_) => return is(keys.typed(key, stack.place(), |command| led(command, shown), &shown.context())),
    };
    let press = &Press::of(key);
    for (layer, ahead) in stack.walk() {
        for ahead in ahead {
            match resolve(keys, press, shown, |entry| ahead.holds(entry)) {
                KeyResolution::Runs(found) => return found == command,
                KeyResolution::Idle if ahead.stops_idle() => return false,
                _ => {}
            }
        }
        match layer {
            Layer::Pane(pane) => {
                let Some(keys_of) = shown.pane(pane) else { return false };
                let reaches = Reaches::of(keys_of);
                return match resolve(keys, press, shown, |entry| reaches.pane(entry.command)) {
                    KeyResolution::Runs(found) => found == command,
                    KeyResolution::Idle if moves(keys, press, shown) => false,
                    _ if keys_of.holds_keys => false,
                    _ => is(resolve(keys, press, shown, |entry| reaches.thread(entry.command))),
                };
            }
            Layer::Column(Column::Threads) => {
                if shown.list_asks() && !runs_over_the_list(entry_of(command)) {
                    return false;
                }
                return is(resolve(keys, press, shown, |_| true));
            }
            Layer::Column(Column::Details) if shown.details_marked() => {
                match resolve(keys, press, shown, |entry| entry.reach.holds(Reach::DETAILS)) {
                    KeyResolution::Runs(found) => return found == command,
                    KeyResolution::Idle => return false,
                    KeyResolution::Unbound => {}
                }
            }
            Layer::Dialog(kind) => {
                return shown.opened_by(kind) == Some(command)
                    && is(keys.pressed(
                        press,
                        stack.place(),
                        |cmd| (cmd == command).then_some(true),
                        &shown.context(),
                    ));
            }
            Layer::Page(page) if page.holds_keys() => return false,
            _ => {}
        }
    }
    false
}

/// Whether the command works now from the leader's lists, which reach it wherever it applies, over what the keys
/// pressed on their own would go to first: `None` where the lists do not reach it.
pub fn led<P: Copy + PartialEq>(command: Command, shown: &impl Shown<P>) -> Option<bool> {
    let stack = shown.stack();
    let dialog = stack.dialog();
    if dialog.and_then(|kind| shown.opened_by(kind)) == Some(command) {
        return Some(true);
    }
    let entry = entry_of(command);
    let anywhere = Ahead::Anywhere.holds(entry);
    if (dialog.is_some_and(|kind| !kind.handles(command)) && !anywhere)
        || (shown.list_asks() && !runs_over_the_list(entry) && !anywhere)
        || (command.sends() && !shown.context().composer)
        || stack.companion().and_then(|pane| shown.pane(pane)).is_some_and(|pane| Reaches::of(pane).lacks(command))
    {
        return None;
    }
    // The leader addresses the app wherever the keys are, so what works anywhere works from a terminal too, quitting
    // included: only a key pressed on its own is the shell's there.
    Some(if anywhere { shown.available(command) } else { works(command, shown) })
}

/// What the press runs where the keys are now, of the commands `reaches` holds.
fn resolve<P: Copy + PartialEq>(
    keys: &Keys,
    press: &Press,
    shown: &impl Shown<P>,
    reaches: impl Fn(&CommandEntry) -> bool,
) -> KeyResolution {
    let place: CommandPlace = shown.stack().place();
    keys.pressed(press, place, |command| reaches(entry_of(command)).then(|| works(command, shown)), &shown.context())
}

/// Whether the key is bound to a move, wherever the move would go.
fn moves<P: Copy + PartialEq>(keys: &Keys, press: &Press, shown: &impl Shown<P>) -> bool {
    let place = shown.stack().place();
    let moving = |command: Command| (matches!(command, Command::Focus(_)) || command.cycles()).then_some(false);
    keys.pressed(press, place, moving, &shown.context()) == KeyResolution::Idle
}

fn run(command: Command, press: &Press) -> Routed {
    if press.repeat && command.once() { Routed::Taken } else { Routed::Run(command) }
}
