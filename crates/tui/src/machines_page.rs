//! The machines page, which c in the list shows in its place, as T3 Code's settings show the machines it links with:
//! this machine, how other machines can reach it, which enter there chooses among three, where its daemon listens
//! for them, and each code it made that no machine has used yet, with the time it has left, which enter there
//! revokes, as T3 Code lists its pairing links not yet used; each machine linked with this one, once, whichever
//! ways it is linked, with its direction, its addresses, and how its link stands; and the devices on the tailnet signed
//! in to Tailscale as this machine's user that this machine does not reach, which the daemon reads from this machine's
//! Tailscale as the page opens and again on r.
//!
//! A link runs one way, as T3 Code's does. Enter on a device links this machine to it, one way, with no code. Enter on
//! a linked machine opens it, each direction a switch of its own, as T3 Code's details of a machine show what it links
//! to and what links to it, each link made and forgotten on its own: turning on the way from the other machine to this
//! one is T3 Code's "Link back…", which asks the other machine to reach this one, and names that machine to the daemon,
//! which goes on only where the machine that answers has its key. A machine that only reaches this one is come to be
//! reached from the list of devices, as the daemon keeps no address of it to dial. A machine this one reaches has a
//! third switch, Switched on, T3 Code's switch of a saved environment: off, which is asked first, as the tasks
//! delegated there are told to stop, the machine stays kept and nothing here links to it, until it is switched on
//! again, which asks nothing. It has a fourth, Agents here work there, its agent link, T3 Code's peer link: what
//! lets this machine's agents delegate there, apart from reaching it, which shows its threads here. A machine comes to
//! be reached with it off. Turning it on asks nothing, and off, which is asked first, stops agents here starting more
//! work there and leaves a task delegated there to run to its end. Under the way from the other
//! machine to this one, where it is on, the view says whether that machine is connected now, or when it last was, as
//! T3 Code says of each client that reaches it. Forget there forgets both. Pairing by code stays, for a machine not on
//! the tailnet: p pairs with one by its address and code, or by a pairing link, and a makes a code for one to pair
//! with this one, shown until it is used, revoked, runs out, or the page is left.
//!
//! Each goes to this machine's daemon, which alone pairs and keeps the pairings, and knows a machine by its key, and
//! which tells the interface of every change, by whichever client, as [`lithium_protocol::DaemonMessage::Machines`],
//! and of how this machine can be reached, with where it listens, as [`lithium_protocol::DaemonMessage::Reachability`].
//! What the page shows of a direction, a switch, a link another machine holds, a code, or of how this machine can be
//! reached, is what the daemon last told, never what the page asked, and where the daemon is lost, what it keeps in
//! memory alone, its codes and the links other machines hold to it, is said not to be known.

use crate::fit::{columns, cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::link::{Answered, Disconnected};
use crate::machines::{
    self, ADDRESS_FAULT, clock, direction, is_pairing_link, lasting, pairing_link, read_pairing_link,
};
use lithium_protocol::machines::{
    Allowed, Entry, Linked, MachinesAnswer, MachinesRequest, PairingCode, ReachableBy, Side, TailnetDevice, UnusedCode,
    Ways, reached_back_at,
};
use opentui::input::{KeyCode, KeyEvent, KeyEventKind, Modifiers};
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::net::{IpAddr, SocketAddr};

/// What the user chose on the page.
#[derive(Debug, PartialEq, Eq)]
pub enum Chosen {
    Back,
    /// To ask this machine's daemon `asked`, numbered `request`, whose answer the page is to be given.
    Ask {
        request: u64,
        asked: MachinesRequest,
    },
}

/// A row of the page the cursor can be on, by what it shows, so that the cursor stays on it however the lists change
/// around it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    /// How this machine can be reached, the first row.
    Reachable,
    /// A code not yet used, by the number the daemon lists it by.
    Code(u64),
    Linked(Named),
    /// A device on the tailnet this machine does not reach, by the address the daemon dials it at, its first, which is its own
    /// on the tailnet as its name need not be.
    Device(IpAddr),
}

/// A machine linked with this one, by the name it is reached by and the name it is allowed under, as the daemon told
/// them: a name is unique only within its list, so the two together are the machine's own.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Named {
    reached: Option<String>,
    allowed: Option<String>,
}

impl Named {
    fn of(linked: &Linked) -> Self {
        let reached = linked.reaches.as_ref().map(|reached| reached.name.clone());
        Self { reached, allowed: linked.allowed_as().map(str::to_owned) }
    }

    /// The machine of `machines` it is now, where that is sure, `before` being the machines as they were: itself, or,
    /// where a way of it has changed, the one with its name in a list it had a name in, unless that one has a name
    /// another machine had before, in which case a name may have gone from one machine to another.
    fn now<'a>(&self, before: &[Linked], machines: &'a [Linked]) -> Option<&'a Linked> {
        if let Some(exact) = machines.iter().find(|linked| Self::of(linked) == *self) {
            return Some(exact);
        }
        let shares = |linked: &&Linked| {
            let now = Self::of(linked);
            now.reached.is_some() && now.reached == self.reached || now.allowed.is_some() && now.allowed == self.allowed
        };
        let candidate = machines.iter().find(shares)?;
        let now = Self::of(candidate);
        let others = before.iter().map(Self::of).filter(|was| was != self);
        let sure = |name: &Option<String>, was: &Option<String>, of: fn(&Self) -> &Option<String>| {
            name.is_none() || name == was || was.is_none() && !others.clone().any(|other| of(&other) == name)
        };
        let sure = sure(&now.reached, &self.reached, |named| &named.reached)
            && sure(&now.allowed, &self.allowed, |named| &named.allowed);
        sure.then_some(candidate)
    }
}

/// A row of a machine's view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Switch {
    /// Whether this machine reaches it.
    There,
    /// Whether it reaches this machine.
    Back,
    /// Whether it is switched on, for a machine this one reaches.
    On,
    /// Whether this machine's agents may work there, its agent link, for a machine this one reaches.
    Agents,
    Forget,
}

/// The rows of the view of `linked`, in the order they show: a machine that only reaches this one has no switch to
/// switch it off by, as turning its one way off is the same act, and no agent link, which runs from this machine.
fn switches(linked: &Linked) -> Vec<Switch> {
    let reached = linked.reaches.is_some().then_some([Switch::On, Switch::Agents]);
    [Switch::There, Switch::Back].into_iter().chain(reached.into_iter().flatten()).chain([Switch::Forget]).collect()
}

/// How this machine can be reached, each value in the order the choice of it lists them.
const CHOICES: [ReachableBy; 3] = [ReachableBy::Nobody, ReachableBy::Code, ReachableBy::Tailscale];

/// The width of the labels of the lines under This machine, in columns, the longer's.
const LABEL: usize = "Listens for other machines at".len();

/// What the page asks the user to type, or to confirm.
#[derive(Clone, Debug)]
enum Asking {
    /// The address of a machine to pair with, or a pairing link, which holds its code too.
    Address,
    /// The code the machine at the address made.
    Code(SocketAddr),
    /// The name to know the machine at the address by.
    Name(SocketAddr, PairingCode),
    /// The name to know the machine that pairs with a code by.
    Allowed,
    /// Whether to turn off a switch of the machine shown, by asking the daemon this, which ctrl+y confirms.
    TurnOff(Switch, MachinesRequest),
    /// Whether to let no machine reach this one, which ends the links of the machines it allows, and which ctrl+y
    /// confirms.
    Nobody,
    /// Whether to revoke the code of this number, made for the machine of this name, which ctrl+y confirms.
    Revoke(u64, String),
}

/// A code the daemon made here for one machine to pair with this one, which the page shows for as long as the daemon
/// lists the code of its number as good and unused, and the page is not left: the daemon keeps what the code is for and
/// when it runs out, and the page alone what it reads.
struct Code {
    id: u64,
    code: PairingCode,
}

/// The tailnet as the daemon last listed it: the devices of this machine's user, and this machine's own addresses
/// there, which tell where they reach it only as crossed with where the daemon listens now.
struct Tailnet {
    devices: Vec<TailnetDevice>,
    own: Vec<IpAddr>,
}

pub struct MachinesPage {
    pub view: View,
    rows: View,
    notice: Text,
    prompt: Text,
    keys: Text,
    /// What the keys line names, which the keys view lists whole.
    pub named: KeysLine,
    /// Each machine linked with this one, as the daemon last told, once it has.
    machines: Option<Vec<Linked>>,
    /// The codes yet to be used, as the daemon last told them.
    codes: Vec<UnusedCode>,
    /// Whether the daemon has been lost since it last told the machines, so that what it keeps in memory alone, its
    /// codes and the links other machines hold to it, is not known.
    lost: bool,
    /// The time the page was last drawn at, in seconds since the Unix epoch, by which a code has run out or not.
    now: u64,
    /// How this machine can be reached, and where the daemon listens for other machines, as the daemon last told them,
    /// once it has, in the one message that carries both, so that the two shown never disagree.
    reachable: Option<(ReachableBy, Vec<SocketAddr>)>,
    /// The tailnet as the daemon last listed it, or why it could not, once it has answered since the page opened.
    tailnet: Option<Result<Tailnet, String>>,
    /// The number of the request for the tailnet's devices yet to be answered, if any. It waits apart from `waiting`,
    /// as Tailscale may be slow to answer and nothing else on the page waits on it.
    listing: Option<u64>,
    cursor: Option<Row>,
    /// The machine whose view shows, and the row of the view the cursor is on.
    opened: Option<(Named, Switch)>,
    /// The value of how this machine can be reached that the cursor is on, while the choice of it shows in the list's
    /// place.
    choosing: Option<ReachableBy>,
    /// The value the daemon last refused to set how this machine can be reached to, and why, which the choice shows
    /// under that value until it is left or asked again.
    refused: Option<(ReachableBy, String)>,
    /// What the user is asked to type, if anything, and what they have typed.
    asking: Option<(Asking, String)>,
    code: Option<Code>,
    /// What the daemon was last asked and has yet to answer, by its number, as one request goes at a time.
    waiting: Option<(u64, MachinesRequest)>,
    /// Whether the daemon has told the lists since the last request was asked.
    listed_since_asked: bool,
    /// Whether the daemon has told how this machine can be reached since the last request was asked.
    reached_since_asked: bool,
    /// Whether the daemon answered that it changed the lists, which it has yet to tell. Until it does the page shows
    /// the lists from before, and asks nothing more, so that a key pressed again is not taken for a second request.
    settling: bool,
    /// The number of the last request asked.
    asked: u64,
    /// What the page says of what was done, or why it was not, until the next key.
    said: Option<(String, bool)>,
    theme: Theme,
    room: Room,
}

const MOVE_KEYS: &[Hint] = &[Hint::own("esc", "back"), Hint::own("↑↓", "move"), Hint::own("ctrl+c", "quit")];

/// The keys that work in the list and a machine's view alike, while nothing waits.
const PAGE_KEYS: &[Hint] =
    &[Hint::own("p", "pair by code"), Hint::own("a", "make a code"), Hint::own("r", "refresh Tailscale")];

impl MachinesPage {
    /// A machines page, hidden, which knows nothing of the machines until the daemon tells it.
    pub fn new(app: &App, room: &Room, named: KeysLine) -> Self {
        let theme = app.theme();
        let title = Text::new(app, "Machines").fg(theme.highlight_fg).bold().wrap(WrapMode::None);
        let bar = View::new(app).row().padding_x(1).bg(theme.highlight_bg).child(&title);
        let rows = View::new(app).column().grow(1.0).overflow(Overflow::Hidden);
        let notice = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let prompt = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let keys = Text::new(app, "").fg(theme.muted).wrap(WrapMode::None);
        let view =
            View::new(app).column().grow(1.0).child(&bar).child(&rows).child(&notice).child(&prompt).child(&keys);
        view.visible(false);
        Self {
            view,
            rows,
            notice,
            prompt,
            keys,
            named,
            machines: None,
            codes: Vec::new(),
            lost: false,
            now: 0,
            reachable: None,
            tailnet: None,
            listing: None,
            cursor: None,
            opened: None,
            choosing: None,
            refused: None,
            asking: None,
            code: None,
            waiting: None,
            listed_since_asked: false,
            reached_since_asked: false,
            settling: false,
            asked: 0,
            said: None,
            theme,
            room: room.clone(),
        }
    }

    /// Shows the page as it is first opened: the list, nothing asked, no code, the cursor on its first row, and the
    /// tailnet's devices yet to be listed, which the daemon is to be asked for.
    pub fn open(&mut self) -> Option<Chosen> {
        (self.asking, self.code, self.said, self.tailnet, self.opened) = (None, None, None, None, None);
        (self.choosing, self.refused) = (None, None);
        self.cursor = self.rows_in_order().into_iter().next();
        self.view.visible(true);
        self.list_tailnet()
    }

    /// Shows the page again as it was, as when what covered it goes.
    pub fn show(&mut self) {
        self.view.visible(true);
    }

    pub fn hide(&mut self) {
        self.view.visible(false);
    }

    /// Takes the machines linked with this one, and the codes yet to be used, as the daemon now has them, keeping the
    /// cursor on its machine where that is still listed, and on a device just linked, which is listed as a machine
    /// now. The code shown goes once the daemon no longer lists it, as it has then been used or revoked. A machine's
    /// view closes once it is not sure to be listed still, and a question about a machine goes, said to have, once
    /// that machine changes at all, so that what is confirmed is always asked of the machine as it shows.
    pub fn listed(&mut self, machines: Vec<Linked>, codes: Vec<UnusedCode>) {
        self.code.take_if(|made| !codes.iter().any(|code| code.id == made.id));
        let before = self.machines.as_deref().unwrap_or_default();
        let now = match &self.cursor {
            Some(Row::Device(ip)) => machines.iter().find(|linked| reached_at(linked, *ip)),
            Some(Row::Linked(named)) => named.now(before, &machines),
            Some(Row::Reachable | Row::Code(_)) | None => None,
        };
        let cursor = now.map(|linked| Row::Linked(Named::of(linked)));
        let opened = self.opened.take();
        let asked_of = opened.as_ref().map(|(named, _)| named.clone());
        self.opened = opened.and_then(|(named, on)| {
            let linked = named.now(before, &machines)?;
            let on = if switches(linked).contains(&on) { on } else { Switch::There };
            Some((Named::of(linked), on))
        });
        if let Some(cursor) = cursor {
            self.cursor = Some(cursor);
        }
        let as_asked = |named: &Named| {
            let now = machines.iter().find(|linked| Named::of(linked) == *named);
            let unchanged = |(now, before): (&Linked, &Linked)| {
                switches(now).into_iter().all(|switch| is_on(now, switch) == is_on(before, switch))
            };
            now.zip(self.machine(named)).is_some_and(unchanged)
        };
        if let (Some((Asking::TurnOff(..), _)), Some(named)) = (&self.asking, &asked_of)
            && !as_asked(named)
        {
            self.asking = None;
            let name = named.reached.as_ref().or(named.allowed.as_ref()).cloned().unwrap_or_default();
            self.said =
                Some((format!("{name} changed meanwhile, so nothing was done: ask again of what shows now."), true));
        }
        self.keeping_cursor(|page| (page.machines, page.codes, page.lost) = (Some(machines), codes, false));
        (self.listed_since_asked, self.settling) = (true, false);
    }

    /// Takes how this machine can be reached, `by`, and where the daemon listens, `listening`, as the daemon now has
    /// them.
    pub fn reached(&mut self, by: ReachableBy, listening: Vec<SocketAddr>) {
        self.reachable = Some((by, listening));
        (self.reached_since_asked, self.settling) = (true, false);
    }

    /// Takes it that this machine's daemon is lost, so that how this machine can be reached, its codes, and the links
    /// other machines hold to it are not known until a daemon says them again: the choice closes, a question to
    /// confirm goes, and a request waiting on an answer is given up, said to have been.
    pub fn daemon_lost(&mut self) {
        (self.reachable, self.choosing, self.refused) = (None, None, None);
        self.keeping_cursor(|page| page.lost = true);
        if matches!(self.asking, Some((Asking::TurnOff(..) | Asking::Nobody | Asking::Revoke(..), _))) {
            self.asking = None;
        }
        if self.waiting.take().is_some() || self.settling {
            self.said = Some(("The daemon was lost before it answered: ask again once it is back.".to_owned(), true));
        }
        self.settling = false;
    }

    /// Changes the rows by `change`, keeping the cursor on what it was on where that is still listed, or else at its
    /// place.
    fn keeping_cursor(&mut self, change: impl FnOnce(&mut Self)) {
        let at = self.cursor.as_ref().and_then(|cursor| self.rows_in_order().iter().position(|row| row == cursor));
        change(self);
        let rows = self.rows_in_order();
        if !self.cursor.as_ref().is_some_and(|cursor| rows.contains(cursor)) {
            self.cursor = at.and_then(|at| rows.get(at.min(rows.len().saturating_sub(1)))).or(rows.first()).cloned();
        }
    }

    /// Asks the daemon for the tailnet's devices, unless it has yet to answer the last time it was asked.
    fn list_tailnet(&mut self) -> Option<Chosen> {
        if self.listing.is_some() {
            return None;
        }
        self.asked += 1;
        self.listing = Some(self.asked);
        Some(Chosen::Ask { request: self.asked, asked: MachinesRequest::Tailnet })
    }

    /// Takes the answer to what was asked, if it is to the request the page waits on.
    pub fn answered(&mut self, app: &App, Answered { request, answer }: Answered) {
        if self.listing.take_if(|waits_on| *waits_on == request).is_some() {
            let listed = match answer {
                Ok(MachinesAnswer::Tailnet { devices, own }) => Ok(Tailnet { devices, own }),
                Err(reason) | Ok(MachinesAnswer::Refused { reason } | MachinesAnswer::Unreachable { reason }) => {
                    Err(reason)
                }
                Ok(_) => Err("the daemon answered with what was not asked".to_owned()),
            };
            self.keeping_cursor(|page| page.tailnet = Some(listed));
            return;
        }
        let Some((_, asked)) = self.waiting.take_if(|(waits_on, _)| *waits_on == request) else { return };
        if let MachinesRequest::SetReachability { by } = asked {
            let refused = match answer {
                Ok(MachinesAnswer::Reachability { .. }) => {
                    self.settling = !self.reached_since_asked;
                    None
                }
                Err(reason) | Ok(MachinesAnswer::Refused { reason } | MachinesAnswer::Unreachable { reason }) => {
                    Some(shown_reason(app, &reason))
                }
                Ok(_) => Some("the daemon answered with what was not asked".to_owned()),
            };
            match (refused, self.choosing) {
                (Some(reason), Some(_)) => self.refused = Some((by, reason)),
                (Some(reason), None) => {
                    self.said = Some((format!("Cannot change how this machine can be reached: {reason}"), true));
                }
                (None, _) => {}
            }
            return;
        }
        let failed = |doing: &str, reason: &str| (format!("Cannot {doing}: {}", shown_reason(app, reason)), true);
        let doing = match &asked {
            MachinesRequest::Allow { .. } => "make a code",
            MachinesRequest::Pair { .. } | MachinesRequest::PairTailnet { .. } => "link",
            MachinesRequest::Switch { on: true, .. } => "switch it on",
            MachinesRequest::Switch { on: false, .. } => "switch it off",
            MachinesRequest::SetAgentLink { on: true, .. } => "let agents here work there",
            MachinesRequest::SetAgentLink { on: false, .. } => "stop agents here working there",
            MachinesRequest::Revoke { .. } => "revoke the code",
            _ => "forget it",
        };
        let changed = !matches!(asked, MachinesRequest::Allow { .. });
        self.said = match (asked, answer) {
            (_, Err(reason) | Ok(MachinesAnswer::Refused { reason } | MachinesAnswer::Unreachable { reason })) => {
                Some(failed(doing, &reason))
            }
            (MachinesRequest::Allow { .. }, Ok(MachinesAnswer::Code { id, code, .. })) => {
                self.code = Some(Code { id, code });
                None
            }
            (MachinesRequest::Switch { name, on }, Ok(MachinesAnswer::Switched { told, not_told })) => {
                self.settling = !self.listed_since_asked;
                Some((machines::switched(&name, on, told, not_told), false))
            }
            (asked, Ok(MachinesAnswer::Done)) => {
                self.settling = changed && !self.listed_since_asked;
                machines::done(&asked).map(|said| (said, false))
            }
            (MachinesRequest::PairTailnet { ways, .. }, Ok(MachinesAnswer::Paired { name, address })) => {
                self.settling = !self.listed_since_asked;
                Some((machines::paired(ways, &name, address), false))
            }
            _ => Some(failed(doing, "the daemon answered with what was not asked")),
        };
    }

    /// Takes it that the time is `now`, in seconds since the Unix epoch: a code that has run out is listed no more,
    /// and neither shown nor asked about.
    fn at(&mut self, now: u64) {
        self.keeping_cursor(|page| page.now = now);
        let good = |id: u64| self.unused().any(|code| code.id == id);
        let (shown, asked) = (
            self.code.as_ref().is_some_and(|made| self.codes.iter().any(|code| code.id == made.id) && !good(made.id)),
            matches!(&self.asking, Some((Asking::Revoke(id, _), _)) if !good(*id)),
        );
        if shown {
            self.code = None;
        }
        if asked {
            self.asking = None;
        }
    }

    /// The codes yet to be used that are good still, as the daemon last told them, if it is there.
    fn unused(&self) -> impl Iterator<Item = &UnusedCode> {
        self.codes.iter().filter(|code| !self.lost && code.expires > self.now)
    }

    /// Takes `text`, pasted, as typed, if the page asks for something to be typed.
    pub fn paste(&mut self, text: &str) {
        if let Some((asking, typed)) = &mut self.asking
            && !matches!(asking, Asking::TurnOff(..) | Asking::Nobody | Asking::Revoke(..))
        {
            typed.extend(text.chars().filter(|char| !matches!(char, '\n' | '\r')));
        }
    }

    /// Whether the page waits on the daemon, and so asks it nothing more.
    fn busy(&self) -> bool {
        self.waiting.is_some() || self.settling
    }

    /// Acts on `key`, and says what the user chose by it, if anything. A key held down, where the terminal says so,
    /// is pressed once, but for the arrows.
    pub fn key(&mut self, key: &KeyEvent) -> Option<Chosen> {
        if key.kind == KeyEventKind::Release {
            return None;
        }
        if key.kind != KeyEventKind::Repeat {
            self.said = None;
        }
        if self.asking.is_some() {
            return self.typed(key);
        }
        if self.opened.is_some() {
            return self.view_key(key);
        }
        if self.choosing.is_some() {
            return self.choice_key(key);
        }
        let rows = self.rows_in_order();
        let at = self.cursor.as_ref().and_then(|cursor| rows.iter().position(|row| row == cursor)).unwrap_or(0);
        match () {
            () if key.matches("escape") => return Some(Chosen::Back),
            () if key.matches("up") => self.cursor = rows.get(at.saturating_sub(1)).cloned(),
            () if key.matches("down") => self.cursor = rows.get((at + 1).min(rows.len().saturating_sub(1))).cloned(),
            () if key.kind == KeyEventKind::Repeat => {}
            () if key.matches("r") => return self.list_tailnet(),
            () if self.busy() => {}
            () if key.matches("p") => self.asking = Some((Asking::Address, String::new())),
            () if key.matches("a") => self.asking = Some((Asking::Allowed, String::new())),
            () if key.matches("enter") => match self.cursor.clone() {
                Some(Row::Reachable) if let Some((by, _)) = self.reachable => {
                    (self.choosing, self.refused) = (Some(by), None);
                }
                Some(Row::Code(id)) => {
                    let name = self.unused().find(|code| code.id == id).map(|code| code.name.clone());
                    self.asking = name.map(|name| (Asking::Revoke(id, name), String::new()));
                }
                Some(Row::Linked(named)) if self.machine(&named).is_some() => {
                    self.opened = Some((named, Switch::There));
                }
                Some(Row::Device(address)) => {
                    let device = address.to_string();
                    return Some(self.ask(MachinesRequest::PairTailnet {
                        device,
                        name: None,
                        port: None,
                        ways: Ways::There,
                        known: None,
                    }));
                }
                _ => {}
            },
            () => {}
        }
        None
    }

    /// Acts on `key` while a machine's view shows: escape goes back to the list, on the machine, and enter turns the
    /// switch the cursor is on.
    fn view_key(&mut self, key: &KeyEvent) -> Option<Chosen> {
        let (named, on) = self.opened.clone()?;
        let switches = self.shown().map_or(Vec::new(), switches);
        let at = switches.iter().position(|switch| *switch == on).unwrap_or(0);
        let moved = |to: usize| switches.get(to.min(switches.len().saturating_sub(1))).copied().unwrap_or(on);
        match () {
            () if key.matches("escape") => {
                self.opened = None;
                self.cursor = Some(Row::Linked(named));
            }
            () if key.matches("up") => self.opened = Some((named, moved(at.saturating_sub(1)))),
            () if key.matches("down") => self.opened = Some((named, moved(at + 1))),
            () if key.kind == KeyEventKind::Repeat => {}
            () if key.matches("r") => return self.list_tailnet(),
            () if self.busy() => {}
            () if key.matches("p") || key.matches("a") => {
                (self.opened, self.cursor) = (None, Some(Row::Linked(named)));
                let asking = if key.matches("p") { Asking::Address } else { Asking::Allowed };
                self.asking = Some((asking, String::new()));
            }
            () if key.matches("enter") => return self.turn(on),
            () => {}
        }
        None
    }

    /// Acts on `key` while the choice of how this machine can be reached shows: escape goes back to the list, and
    /// enter sets the value the cursor is on, which only that does.
    fn choice_key(&mut self, key: &KeyEvent) -> Option<Chosen> {
        let on = self.choosing?;
        let at = CHOICES.iter().position(|by| *by == on).unwrap_or(0);
        match () {
            () if key.matches("escape") => (self.choosing, self.refused) = (None, None),
            () if key.matches("up") => self.choosing = Some(CHOICES[at.saturating_sub(1)]),
            () if key.matches("down") => self.choosing = Some(CHOICES[(at + 1).min(CHOICES.len() - 1)]),
            () if key.kind == KeyEventKind::Repeat || self.busy() => {}
            () if key.matches("enter") => return self.reach_by(on),
            () => {}
        }
        None
    }

    /// Sets how this machine can be reached to `by`, where it is not that now, asking first where that ends the links
    /// of machines this one allows.
    fn reach_by(&mut self, by: ReachableBy) -> Option<Chosen> {
        if self.reachable.as_ref()?.0 == by {
            return None;
        }
        let allows = self.machines.iter().flatten().any(|linked| linked.allowed.is_some());
        if by == ReachableBy::Nobody && allows {
            self.asking = Some((Asking::Nobody, String::new()));
            return None;
        }
        Some(self.ask(MachinesRequest::SetReachability { by }))
    }

    /// Turns `switch` of the machine shown: off, once confirmed, by forgetting that way, or by switching the machine
    /// off, which tells the tasks delegated there to stop; or on, at once, the machine switched off, and the way back,
    /// where it can be from here, by pairing over Tailscale with that machine alone, and the agent link.
    fn turn(&mut self, switch: Switch) -> Option<Chosen> {
        let linked = self.shown()?.clone();
        let forget = |name: &str, side, both_ways| MachinesRequest::Forget { name: name.to_owned(), side, both_ways };
        let switched = |name: &str, on| MachinesRequest::Switch { name: name.to_owned(), on };
        let agents = |name: &str, on| MachinesRequest::SetAgentLink { name: name.to_owned(), on };
        let off = match (switch, &linked.reaches, linked.allowed_as()) {
            (Switch::On, Some(reached), _) if reached.off => return Some(self.ask(switched(&reached.name, true))),
            (Switch::On, Some(reached), _) => Some(switched(&reached.name, false)),
            (Switch::Agents, Some(reached), _) if !reached.agent_link => {
                return Some(self.ask(agents(&reached.name, true)));
            }
            (Switch::Agents, Some(reached), _) => Some(agents(&reached.name, false)),
            (Switch::Forget, Some(reached), allowed) => Some(forget(&reached.name, Side::Reaches, allowed.is_some())),
            (Switch::Forget, None, Some(allowed)) => Some(forget(allowed, Side::Allowed, false)),
            (Switch::There, Some(reached), _) => Some(forget(&reached.name, Side::Reaches, false)),
            (Switch::Back, _, Some(allowed)) => Some(forget(allowed, Side::Allowed, false)),
            _ => None,
        };
        if let Some(off) = off {
            self.asking = Some((Asking::TurnOff(switch, off), String::new()));
            return None;
        }
        let (Switch::Back, Some(reached)) = (switch, &linked.reaches) else { return None };
        let at = self.back_from_here(&linked).ok()?;
        let known = Some(Entry { side: Side::Reaches, name: reached.name.clone() });
        let (device, name) = (at.ip().to_string(), Some(reached.name.clone()));
        Some(self.ask(MachinesRequest::PairTailnet { device, name, port: Some(at.port()), ways: Ways::Back, known }))
    }

    /// Where to dial `linked`, which this machine reaches, to ask it to reach this one, or why it cannot be asked from
    /// here: this machine must let machines reach it, and listen at its address on the tailnet, and `linked` must be
    /// one of the user's devices there.
    fn back_from_here(&self, linked: &Linked) -> Result<SocketAddr, String> {
        let name = linked.name();
        let elsewhere =
            format!("on {name}, link it to this machine, or make a code here with a for {name} to pair with.");
        let listening = match &self.reachable {
            None => return Err("Not yet told by the daemon how this machine can be reached.".to_owned()),
            Some((ReachableBy::Nobody, _)) => {
                return Err(format!(
                    "This machine can be reached by nobody, so {name} could not reach it: set Can be reached by, the \
                     page's first row, to let machines in."
                ));
            }
            Some((_, listening)) if listening.is_empty() => {
                return Err(format!(
                    "This machine listens at no address yet, so {name} could not reach it: its daemon tries again \
                     every five seconds to listen where it was told to."
                ));
            }
            Some((_, listening)) => listening,
        };
        match &self.tailnet {
            None => Err(format!("Asking Tailscale whether {name} can be asked from here.")),
            Some(Err(reason)) => Err(format!(
                "Tailscale here cannot be asked ({reason}), so {name} cannot be asked from here: {elsewhere}"
            )),
            Some(Ok(tailnet)) if reached_back_at(&tailnet.own, listening).is_none() => Err(format!(
                "This machine does not listen at its Tailscale address, so {name} cannot be asked from here: make a \
                 code here with a for {name} to pair with."
            )),
            Some(Ok(tailnet)) => {
                let at = |device: &TailnetDevice| device.addresses.iter().any(|ip| reached_at(linked, *ip));
                let device = tailnet.devices.iter().any(at);
                let reached = linked.reaches.iter().flat_map(|reached| reached.addresses.first());
                let address = reached.copied().next().filter(|_| device);
                address.ok_or(format!(
                    "{name} is not one of your devices on Tailscale here, so it cannot be asked from here: {elsewhere}"
                ))
            }
        }
    }

    /// Acts on `key` while the page asks for something: enter takes what was typed, or says why not and asks again,
    /// escape stops asking, and other keys type; turning a switch off is confirmed by ctrl+y alone, which is never
    /// text, and any other key leaves it on, but a key held down, which asked it.
    fn typed(&mut self, key: &KeyEvent) -> Option<Chosen> {
        let (asking, typed) = self.asking.as_mut()?;
        let confirmed = match asking {
            Asking::TurnOff(_, off) => Some(off.clone()),
            Asking::Nobody => Some(MachinesRequest::SetReachability { by: ReachableBy::Nobody }),
            Asking::Revoke(id, _) => Some(MachinesRequest::Revoke { code: *id }),
            _ => None,
        };
        if let Some(confirmed) = confirmed {
            if key.kind == KeyEventKind::Repeat {
                return None;
            }
            self.asking = None;
            return key.matches("ctrl+y").then(|| self.ask(confirmed));
        }
        match key.code {
            KeyCode::Escape => self.asking = None,
            KeyCode::Backspace => drop(typed.pop()),
            _ if key.matches("ctrl+u") => typed.clear(),
            KeyCode::Char(char) if (key.modifiers.without_locks() & !Modifiers::SHIFT).is_empty() => typed.push(char),
            KeyCode::Enter if key.kind != KeyEventKind::Repeat => {
                let (asking, typed) = self.asking.take()?;
                let typed = typed.trim();
                let next = match asking.clone() {
                    Asking::Address if is_pairing_link(typed) => {
                        read_pairing_link(typed).map(|(address, code)| Asking::Name(address, code))
                    }
                    Asking::Address => typed.parse().map(Asking::Code).map_err(|_| ADDRESS_FAULT.to_owned()),
                    Asking::Code(address) => {
                        PairingCode::read(typed).map(|code| Asking::Name(address, code)).map_err(str::to_owned)
                    }
                    Asking::Name(address, code) => {
                        return Some(self.ask(MachinesRequest::Pair { name: typed.to_owned(), address, code }));
                    }
                    Asking::Allowed => return Some(self.ask(MachinesRequest::Allow { name: typed.to_owned() })),
                    Asking::TurnOff(..) | Asking::Nobody | Asking::Revoke(..) => {
                        unreachable!("a question is confirmed before")
                    }
                };
                match next {
                    Ok(next) => self.asking = Some((next, String::new())),
                    Err(why) => {
                        self.said = Some((format!("Cannot pair: {why}."), true));
                        // What was typed is not kept where it may hold a code, which it would show again.
                        let kept =
                            if matches!(asking, Asking::Address) && !is_pairing_link(typed) { typed } else { "" };
                        self.asking = Some((asking, kept.to_owned()));
                    }
                }
            }
            _ => {}
        }
        None
    }

    /// Numbers `asked`, and waits on its answer.
    fn ask(&mut self, asked: MachinesRequest) -> Chosen {
        self.asked += 1;
        self.waiting = Some((self.asked, asked.clone()));
        (self.listed_since_asked, self.reached_since_asked, self.refused) = (false, false, None);
        Chosen::Ask { request: self.asked, asked }
    }

    /// The machine linked with this one that `named` names, if it is listed.
    fn machine(&self, named: &Named) -> Option<&Linked> {
        self.machines.as_ref()?.iter().find(|linked| Named::of(linked) == *named)
    }

    /// The machine whose view shows, if one does.
    fn shown(&self) -> Option<&Linked> {
        self.opened.as_ref().and_then(|(named, _)| self.machine(named))
    }

    /// The rows the cursor can be on in the list, in the order they show.
    fn rows_in_order(&self) -> Vec<Row> {
        let Some(machines) = &self.machines else { return Vec::new() };
        let codes = self.unused().map(|code| Row::Code(code.id));
        let linked = machines.iter().map(|linked| Row::Linked(Named::of(linked)));
        let devices = self.unlinked().filter_map(|device| device.addresses.first().copied().map(Row::Device));
        [Row::Reachable].into_iter().chain(codes).chain(linked).chain(devices).collect()
    }

    /// The tailnet's devices as the daemon last listed them, if it could, but those at an address the daemon says this
    /// machine reaches a machine at. A device that only reaches this machine is listed, as the daemon keeps no address
    /// of such a machine to tell which device it is.
    fn unlinked(&self) -> impl Iterator<Item = &TailnetDevice> {
        let machines = self.machines.as_deref().unwrap_or_default();
        let devices = self.tailnet.as_ref().and_then(|listed| listed.as_ref().ok());
        let devices = devices.map_or(&[][..], |tailnet| &tailnet.devices);
        let reached = |device: &TailnetDevice| {
            machines.iter().any(|linked| device.addresses.iter().any(|ip| reached_at(linked, *ip)))
        };
        devices.iter().filter(move |device| !reached(device))
    }

    /// The keys that work now, the most important first.
    fn keys_now(&self) -> Vec<Hint> {
        match &self.asking {
            Some((Asking::TurnOff(switch, _), _)) => {
                let turns = match switch {
                    Switch::Forget => "forget",
                    Switch::On => "switch off",
                    Switch::There | Switch::Back | Switch::Agents => "turn off",
                };
                return vec![Hint::own("ctrl+y", turns), Hint::own("any other key", "keeps it")];
            }
            Some((Asking::Nobody, _)) => {
                return vec![Hint::own("ctrl+y", "let nobody in"), Hint::own("any other key", "keeps it")];
            }
            Some((Asking::Revoke(..), _)) => {
                return vec![Hint::own("ctrl+y", "revoke"), Hint::own("any other key", "keeps it")];
            }
            Some((asking, _)) => {
                let enter = match asking {
                    Asking::Name(..) => "pair",
                    Asking::Allowed => "make the code",
                    _ => "next",
                };
                let keys = [Hint::own("enter", enter), Hint::own("esc", "cancel"), Hint::own("ctrl+u", "clear")];
                return keys.into_iter().chain([Hint::own("ctrl+c", "quit")]).collect();
            }
            None => {}
        }
        let mut keys = Vec::new();
        if let Some(on) = self.choosing {
            if !self.busy() && self.reachable.as_ref().is_some_and(|(by, _)| *by != on) {
                keys.push(Hint::own("enter", "set"));
            }
            keys.extend(MOVE_KEYS.iter().cloned());
            return keys;
        }
        if !self.busy() && self.machines.is_some() {
            match (&self.opened, self.shown()) {
                (Some((_, switch)), Some(linked)) => {
                    let can = match switch {
                        Switch::There => is_on(linked, *switch),
                        Switch::Back => is_on(linked, *switch) || self.back_from_here(linked).is_ok(),
                        Switch::On | Switch::Agents | Switch::Forget => true,
                    };
                    let does = match switch {
                        Switch::Forget => "forget",
                        Switch::On if is_on(linked, *switch) => "switch off",
                        Switch::On => "switch on",
                        _ if is_on(linked, *switch) => "turn off",
                        _ => "turn on",
                    };
                    if can {
                        keys.push(Hint::own("enter", does));
                    }
                }
                _ => match self.cursor {
                    Some(Row::Reachable) if self.reachable.is_some() => keys.push(Hint::own("enter", "choose")),
                    Some(Row::Reachable) => {}
                    Some(Row::Code(_)) => keys.push(Hint::own("enter", "revoke")),
                    Some(Row::Linked(_)) => keys.push(Hint::own("enter", "open")),
                    Some(Row::Device(_)) => keys.push(Hint::own("enter", "link")),
                    None => {}
                },
            }
            keys.extend(PAGE_KEYS.iter().cloned());
        }
        keys.extend(MOVE_KEYS.iter().cloned());
        keys
    }

    /// What the page asks, and what has been typed.
    fn asked(&self, app: &App) -> Option<String> {
        let (asking, typed) = self.asking.as_ref()?;
        let question = match asking {
            Asking::Address => "Address or pairing link: ".to_owned(),
            Asking::Code(address) => format!("Pairing code from {address}: "),
            Asking::Name(address, _) => format!("Name to know {address} by: "),
            Asking::Allowed => "Name to know the machine that pairs with the code by: ".to_owned(),
            Asking::Nobody => {
                return Some(
                    "Let nobody reach this machine? The machines it allows lose their links to it.".to_owned(),
                );
            }
            Asking::Revoke(id, name) => {
                let name = one_line(app, name);
                return Some(format!("Revoke code {id} for {name}? No machine can pair with it then."));
            }
            Asking::TurnOff(switch, _) => {
                let name = one_line(app, self.shown().map_or("", Linked::name));
                return Some(match switch {
                    Switch::On => format!(
                        "Switch off {name}? Tasks delegated there from this machine are told to stop, and its \
                         threads no longer show here."
                    ),
                    Switch::There => {
                        format!(
                            "Stop reaching {name}? Its threads no longer show here, and agents here stop working there."
                        )
                    }
                    Switch::Agents => format!(
                        "Stop agents here starting work on {name}? A task delegated there already runs to its end."
                    ),
                    Switch::Back => {
                        format!(
                            "Revoke {name}? It can then no longer reach this machine, and its agents stop working here."
                        )
                    }
                    Switch::Forget => {
                        let shown = self.shown();
                        let forgets = match shown.map(|linked| (linked.reaches.is_some(), linked.allowed.is_some())) {
                            Some((true, true)) => format!(
                                "Forget {name}? This machine stops reaching it, and it can no longer reach this one."
                            ),
                            Some((true, false)) => format!("Forget {name}? This machine stops reaching it."),
                            _ => format!("Forget {name}? It can no longer reach this machine."),
                        };
                        // T3 Code's hint, where there is a switch and it is on.
                        match shown.is_some_and(|linked| is_on(linked, Switch::On)) {
                            true => format!("{forgets} Switch it off instead to keep it."),
                            false => forgets,
                        }
                    }
                });
            }
        };
        Some(format!("{question}{}▏", one_line(app, typed)))
    }

    /// Draws the page as it stands at `now`, in seconds since the Unix epoch, `down` saying why the link to each
    /// machine reached, by its name, is down, while it is.
    pub fn draw<'a>(&mut self, app: &App, now: u64, down: impl Fn(&str) -> Option<&'a Disconnected>) {
        self.at(now);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let confirming = matches!(self.asking, Some((Asking::TurnOff(..) | Asking::Nobody | Asking::Revoke(..), _)));
        // A question to confirm is broken into lines, so that all of it is read; what is typed stays on one.
        let asked = self.asked(app).map_or(Vec::new(), |asked| match confirming {
            true => wrapped(app, &asked, inside),
            false => vec![cut_end(app, &asked, inside)],
        });
        self.prompt.visible(!asked.is_empty()).set_text(asked.join("\n"));
        let said = match (&self.said, self.busy()) {
            (Some((said, refusing)), _) => Some((said.clone(), *refusing)),
            (None, true) => Some(("Asking the daemon.".to_owned(), false)),
            (None, false) => None,
        };
        let theme = self.theme;
        // A reason from the daemon can be long, so it is broken into lines rather than cut.
        let noticed = said.as_ref().map_or(Vec::new(), |(said, _)| wrapped(app, said, inside));
        self.notice.visible(!noticed.is_empty()).set_text(noticed.join("\n"));
        if let Some((_, refusing)) = said {
            self.notice.fg(if refusing { theme.error } else { theme.muted });
        }
        let named = match confirming {
            true => self.named.asked(app, self.keys_now(), usize::from(width)),
            false => self.named.row(app, self.keys_now(), usize::from(width)),
        };
        self.keys.set_text(named);
        let mut lines = Lines { app, theme, inside, drawn: Vec::new() };
        match (&self.machines, self.shown(), self.choosing) {
            (None, _, _) => lines.said("Asking the daemon which machines this one is linked with.", 0),
            (Some(_), _, Some(on)) => self.choice_lines(&mut lines, on),
            (Some(_), Some(linked), None) => self.view_lines(&mut lines, linked, &down),
            (Some(machines), None, None) => self.list_lines(&mut lines, machines, &down),
        }
        self.rows.clear();
        let room = usize::from(height).saturating_sub(2 + asked.len() + noticed.len());
        let at = lines.drawn.iter().position(|(chosen, _)| *chosen).unwrap_or(0);
        let top = (at + 1).saturating_sub(room);
        for (_, line) in lines.drawn.iter().skip(top).take(room) {
            self.rows.add(line);
        }
    }

    /// Adds the lines of the list to `lines`.
    fn list_lines<'a>(&self, lines: &mut Lines, machines: &[Linked], down: &impl Fn(&str) -> Option<&'a Disconnected>) {
        let (app, muted) = (lines.app, Some(self.theme.muted));
        lines.text("This machine");
        let chosen = Some(self.cursor == Some(Row::Reachable));
        let label = pad(app, "Can be reached by", LABEL);
        match &self.reachable {
            Some((by, listening)) => {
                let room = lines.inside.saturating_sub(4 + LABEL + 3);
                let value = match reachable_by(*by) {
                    full if columns(app, full) <= room => full,
                    _ => reachable_by_shortly(*by),
                };
                lines.add(chosen, &[(label, None), (value.to_owned(), None)], None);
                let listens = match &listening[..] {
                    [] => "nowhere".to_owned(),
                    addresses => addresses.iter().map(SocketAddr::to_string).collect::<Vec<_>>().join(", "),
                };
                lines.add(None, &[("    Listens for other machines at".to_owned(), muted), (listens, None)], None);
            }
            None => lines.add(chosen, &[(label, None), ("not yet told by the daemon".to_owned(), muted)], None),
        }
        for code in self.unused() {
            let chosen = Some(self.cursor == Some(Row::Code(code.id)));
            let label = pad(app, &format!("Code {} for {}", code.id, one_line(app, &code.name)), LABEL);
            let left = format!("not yet used, expires in {}", lasting(code.expires - self.now));
            lines.add(chosen, &[(label, None), (left, muted)], None);
        }
        lines.text("");
        lines.add(None, &[("Linked".to_owned(), None)], Some(("direction".to_owned(), muted)));
        let named: Vec<[String; 2]> = machines
            .iter()
            .map(|linked| {
                let addresses = linked.reaches.iter().flat_map(|reached| &reached.addresses);
                [one_line(app, linked.name()), addresses.map(SocketAddr::to_string).collect::<Vec<_>>().join(", ")]
            })
            .collect();
        let widths = [0, 1].map(|column| named.iter().map(|cells| columns(app, &cells[column])).max().unwrap_or(0));
        for (linked, [name, addresses]) in machines.iter().zip(named) {
            let chosen = self.cursor.as_ref() == Some(&Row::Linked(Named::of(linked)));
            let mut parts = vec![(pad(app, &name, widths[0]), None), (pad(app, &addresses, widths[1]), muted)];
            parts.extend(linked.reaches.as_ref().map(|reached| {
                let disconnected = down(&reached.name);
                let (word, color) = stands(self.theme, reached.off, disconnected);
                let why = disconnected.map(|disconnected| format!(": {}", shown_reason(app, &disconnected.reason)));
                (word + &why.unwrap_or_default(), color)
            }));
            lines.add(Some(chosen), &parts, Some((direction(linked).to_owned(), None)));
        }
        if machines.is_empty() {
            lines.said("None yet: enter on a device below links this machine to it, and p pairs with one by code.", 4);
        }
        let made = self.code.as_ref().and_then(|made| Some((made, self.unused().find(|code| code.id == made.id)?)));
        if let Some((code, listed)) = made {
            lines.text("");
            let name = one_line(app, &listed.name);
            lines.text(&format!("Code {} for {name} to pair with this machine, good once:", listed.id));
            lines.text(&format!("    {}", code.code.written()));
            match &self.reachable {
                None => lines.said("Not yet told by the daemon where it listens, so no pairing link shows.", 0),
                Some((ReachableBy::Nobody, _)) => lines.said(
                    "No machine can pair with the code while this machine can be reached by nobody: Can be reached \
                     by, above, lets machines in.",
                    0,
                ),
                Some((_, listening)) if listening.is_empty() => lines.said(
                    "This daemon listens at no address yet, so no machine can pair with the code until it does: its \
                     pairing links show here then.",
                    0,
                ),
                Some((_, listening)) => {
                    for address in listening {
                        lines.text(&format!("    {}", pairing_link(*address, &code.code)));
                    }
                    let addresses: Vec<String> = listening.iter().map(SocketAddr::to_string).collect();
                    let pair = format!(
                        "On {name}, pair with a pairing link, or with an address of {} and the code.",
                        addresses.join(", ")
                    );
                    lines.said(&pair, 0);
                }
            }
            lines.said(&format!("Expires in {}", lasting(listed.expires - self.now)), 0);
        }
        lines.text("");
        let again =
            (self.listing.is_some() && self.tailnet.is_some()).then(|| ("asking Tailscale again".to_owned(), muted));
        lines.add(
            None,
            &[("On your tailnet, not reached from here".to_owned(), None)].into_iter().chain(again).collect::<Vec<_>>(),
            None,
        );
        match &self.tailnet {
            None => lines.said("Asking Tailscale for this machine's devices.", 4),
            Some(Err(reason)) => {
                lines.said(&format!("{}: r asks again, and p pairs by code.", shown_reason(app, reason)), 4)
            }
            Some(Ok(_)) => {
                let devices: Vec<&TailnetDevice> = self.unlinked().collect();
                let width = devices.iter().map(|device| columns(app, &one_line(app, &device.name))).max().unwrap_or(0);
                for device in &devices {
                    let row = device.addresses.first().copied().map(Row::Device);
                    let addresses: Vec<String> = device.addresses.iter().map(ToString::to_string).collect();
                    let online = match device.online {
                        true => ("online".to_owned(), Some(self.theme.success)),
                        false => ("offline".to_owned(), Some(self.theme.warning)),
                    };
                    let parts =
                        [(pad(app, &one_line(app, &device.name), width), None), (addresses.join(", "), muted), online];
                    lines.add(row.as_ref().map(|row| self.cursor.as_ref() == Some(row)), &parts, None);
                }
                if devices.is_empty() {
                    lines.said("None: this machine reaches every other device signed in to Tailscale as its user.", 4);
                }
            }
        }
    }

    /// Adds the lines of the choice of how this machine can be reached to `lines`, the cursor on `on`: each value, the
    /// one in force marked, with what it lets in, and why the daemon refused it, where it last did.
    fn choice_lines(&self, lines: &mut Lines, on: ReachableBy) {
        let muted = Some(self.theme.muted);
        let (now, listening) = self.reachable.as_ref().map_or((None, &[][..]), |(by, at)| (Some(*by), &at[..]));
        let listens = match listening {
            [] => "listens nowhere".to_owned(),
            addresses => {
                format!("listens at {}", addresses.iter().map(SocketAddr::to_string).collect::<Vec<_>>().join(", "))
            }
        };
        lines.add(None, &[("Can be reached by".to_owned(), None), (listens, muted)], None);
        lines.text("");
        for by in CHOICES {
            let mark = if now == Some(by) { "●" } else { "○" };
            lines.add(Some(on == by), &[(format!("{mark} {}", reachable_by(by)), None)], None);
            lines.said(lets_in(by), 6);
            if let Some((_, reason)) = self.refused.as_ref().filter(|(refused, _)| *refused == by) {
                lines.said_in(&format!("Cannot set it: {reason}"), 6, self.theme.error);
            }
        }
    }

    /// Adds the lines of the view of `linked` to `lines`: what it is and how its link stands, and a row for each of
    /// its switches, saying what it means and, where it cannot be turned on from here, or is on and still lets nothing
    /// in, why.
    fn view_lines<'a>(&self, lines: &mut Lines, linked: &Linked, down: &impl Fn(&str) -> Option<&'a Disconnected>) {
        let (app, muted) = (lines.app, Some(self.theme.muted));
        let mut heading = vec![(one_line(app, linked.name()), None)];
        let disconnected = linked.reaches.as_ref().and_then(|reached| down(&reached.name));
        if let Some(reached) = &linked.reaches {
            let addresses: Vec<String> = reached.addresses.iter().map(SocketAddr::to_string).collect();
            heading.extend([(addresses.join(", "), muted), stands(self.theme, reached.off, disconnected)]);
        }
        lines.add(None, &heading, None);
        if let Some(disconnected) = disconnected {
            lines.said(&shown_reason(app, &disconnected.reason), 0);
        }
        lines.text("");
        for switch in switches(linked) {
            let (title, means, under) = match switch {
                Switch::There => (
                    "This machine reaches it",
                    "its threads show here, and run there from here".to_owned(),
                    Vec::from_iter((!is_on(linked, switch)).then(|| reach_by_hand(&one_line(app, linked.name())))),
                ),
                Switch::Back => {
                    let means = "it shows this machine's threads, and its agents may work here";
                    let named_apart = linked.allowed_as().filter(|allowed| *allowed != linked.name());
                    let means = named_apart
                        .map_or(means.to_owned(), |allowed| format!("as {}: {means}", one_line(app, allowed)));
                    let name = one_line(app, linked.name());
                    let under = match &linked.allowed {
                        Some(allowed) => [Some(self.reaching(allowed)), self.unreached(&name)],
                        None => [self.back_from_here(linked).err(), None],
                    };
                    ("It reaches this machine", means, under.into_iter().flatten().collect())
                }
                Switch::On => {
                    let means = match is_on(linked, switch) {
                        true => "off keeps it, and links nothing to it until it is switched on",
                        false => "kept, but not linked: no threads shown, no agent works there",
                    };
                    ("Switched on", means.to_owned(), Vec::new())
                }
                Switch::Agents => {
                    let means = match is_on(linked, switch) {
                        true => "agents here may delegate there, and read its threads",
                        false => "no agent here starts work there; tasks there run to their end",
                    };
                    ("Agents here work there", means.to_owned(), Vec::new())
                }
                Switch::Forget => ("Forget", "forgets every way it is linked".to_owned(), Vec::new()),
            };
            let mut parts = vec![(pad(app, title, 24), None)];
            if switch != Switch::Forget {
                parts.push((pad(app, if is_on(linked, switch) { "Yes" } else { "No" }, 3), None));
            }
            parts.push((means, muted));
            let chosen = self.opened.as_ref().is_some_and(|(_, on)| *on == switch);
            lines.add(Some(chosen), &parts, None);
            for said in under {
                lines.said(&said, 8);
            }
        }
    }

    /// What the daemon last said of the links `allowed`, a machine this one allows, holds to this machine, as T3 Code
    /// says of a client: that it is connected now, and for how long, or when it last connected, or that it has not
    /// yet.
    fn reaching(&self, allowed: &Allowed) -> String {
        match (allowed.connected, allowed.last_connected) {
            _ if self.lost => "Not yet told by the daemon whether it is connected".to_owned(),
            (true, Some(since)) => format!("Connected for {}", lasting(self.now.saturating_sub(since))),
            (true, None) => "Connected".to_owned(),
            (false, Some(at)) => format!("Last connected at {}", clock(at)),
            (false, None) => "Not connected yet".to_owned(),
        }
    }

    /// Why `name`, a machine this one allows, cannot reach it now, as the daemon last said how this machine can be
    /// reached and where it listens, if it cannot.
    fn unreached(&self, name: &str) -> Option<String> {
        match &self.reachable {
            Some((ReachableBy::Nobody, _)) => Some(format!(
                "Nothing can reach this machine while Can be reached by, the page's first row, is Nobody: {name} keeps \
                 its permission, and links again once machines can."
            )),
            Some((_, listening)) if listening.is_empty() => {
                Some(format!("This machine listens at no address yet, so {name} cannot reach it until it does."))
            }
            _ => None,
        }
    }
}

/// The lines the page draws, each with whether the cursor is on it, each cut to `inside` columns.
struct Lines<'a> {
    app: &'a App,
    theme: Theme,
    inside: usize,
    drawn: Vec<(bool, View)>,
}

/// A part of a line: its text, and its color, or else the text's.
type Part = (String, Option<Color>);

impl Lines<'_> {
    /// Adds a line of `parts`, a gap between each, with `right` at its right end, for which the parts give way from
    /// their end, marked as the cursor's or not where `chosen` is given.
    fn add(&mut self, chosen: Option<bool>, parts: &[Part], right: Option<Part>) {
        let app = self.app;
        let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
        let mut room = self.inside;
        if let Some(chosen) = chosen {
            if chosen {
                view.bg(self.theme.surface);
            }
            view.add(&Text::new(app, if chosen { "  › " } else { "    " }).shrink(0.0).wrap(WrapMode::None));
            room = room.saturating_sub(4);
        }
        let kept = right.as_ref().map_or(0, |(right, _)| columns(app, right) + 3);
        room = room.saturating_sub(kept);
        let shown = |text: String, color: Option<Color>| {
            let text = Text::new(app, text).wrap(WrapMode::None);
            color.map_or(text.clone(), |color| text.fg(color))
        };
        for (at, (part, color)) in parts.iter().enumerate() {
            let part = cut_end(app, &if at == 0 { part.clone() } else { format!("   {part}") }, room);
            room = room.saturating_sub(columns(app, &part));
            view.add(&shown(part, *color));
        }
        if let Some((right, color)) = right {
            view.add(&shown(format!("{}{right}", " ".repeat(room + kept - columns(app, &right))), color));
        }
        self.drawn.push((chosen == Some(true), view));
    }

    /// Adds a line of `text`.
    fn text(&mut self, text: &str) {
        self.add(None, &[(text.to_owned(), None)], None);
    }

    /// Adds `said`, muted, broken into lines `indent` columns in.
    fn said(&mut self, said: &str, indent: usize) {
        self.said_in(said, indent, self.theme.muted);
    }

    /// Adds `said` in `color`, broken into lines `indent` columns in.
    fn said_in(&mut self, said: &str, indent: usize, color: Color) {
        for piece in wrapped(self.app, said, self.inside.saturating_sub(indent)) {
            self.add(None, &[(format!("{}{piece}", " ".repeat(indent)), Some(color))], None);
        }
    }
}

/// The word for how the link to a machine stands: none where it is switched `off`, down as `disconnected` says, or
/// else connected, in `theme`'s color for it.
fn stands(theme: Theme, off: bool, disconnected: Option<&Disconnected>) -> Part {
    match disconnected {
        _ if off => ("switched off".to_owned(), Some(theme.muted)),
        Some(disconnected) => {
            let word = if disconnected.retrying { "reconnecting" } else { "disconnected" };
            (word.to_owned(), Some(theme.warning))
        }
        None => ("connected".to_owned(), Some(theme.success)),
    }
}

/// Who can reach this machine, set to `by`, in words that follow "Can be reached by".
fn reachable_by(by: ReachableBy) -> &'static str {
    match by {
        ReachableBy::Nobody => "Nobody",
        ReachableBy::Code => "Machines paired by code",
        ReachableBy::Tailscale => "Your Tailscale devices, and machines paired by code",
    }
}

/// [`reachable_by`] in fewer words, for a narrow terminal.
fn reachable_by_shortly(by: ReachableBy) -> &'static str {
    match by {
        ReachableBy::Tailscale => "Your Tailscale devices, and by code",
        by => reachable_by(by),
    }
}

/// What this machine lets in, set to be reached by `by`.
fn lets_in(by: ReachableBy) -> &'static str {
    match by {
        ReachableBy::Nobody => "No other machine: the daemon listens nowhere, and the links of machines it allows end.",
        ReachableBy::Code => "A machine that pairs with a code made here, and the machines this one allows.",
        ReachableBy::Tailscale => "As by code, and also your devices on Tailscale, which pair with no code.",
    }
}

/// Whether `switch` of `linked` is on, as the daemon told it.
fn is_on(linked: &Linked, switch: Switch) -> bool {
    match switch {
        Switch::There => linked.reaches.is_some(),
        Switch::Back => linked.allowed.is_some(),
        Switch::On => linked.reaches.is_some() && !linked.is_off(),
        Switch::Agents => linked.reaches.as_ref().is_some_and(|reached| reached.agent_link),
        Switch::Forget => true,
    }
}

/// Whether this machine reaches `linked` at `ip`.
fn reached_at(linked: &Linked, ip: IpAddr) -> bool {
    linked.reaches.as_ref().is_some_and(|reached| reached.addresses.iter().any(|address| address.ip() == ip))
}

/// Why this machine cannot come to reach `name`, a machine it does not reach, from its view, and where it can: the
/// daemon keeps no address of a machine it only allows, so which device it is, if any, is not known here.
fn reach_by_hand(name: &str) -> String {
    format!(
        "This machine does not know where {name} is, only that {name} may reach it: if {name} is one of your devices \
         on Tailscale, link it from the page's list of devices not reached from here; if not, make a code on {name} with a, and \
         pair with it here with p."
    )
}

/// `text` followed by spaces to fill `width` of `app`'s columns.
fn pad(app: &App, text: &str, width: usize) -> String {
    format!("{text}{}", " ".repeat(width.saturating_sub(columns(app, text))))
}

#[cfg(test)]
mod tests {
    use crate::link::{Answered, Disconnected};
    use crate::screen::Start;
    use crate::testing::{settled, starting};
    use lithium_protocol::DaemonMessage;
    use lithium_protocol::machines::{Allowed, Linked, MachinesAnswer, ReachableBy, Reached};

    /// The line of `frame` that holds `text`.
    fn line<'a>(frame: &'a str, text: &str) -> &'a str {
        frame.lines().find(|line| line.contains(text)).unwrap_or_else(|| panic!("no {text:?} in\n{frame}"))
    }

    /// Each machine's row says the ways the daemon says it is linked, and a machine's view says the same of each way,
    /// and of its agent link, and changes as the daemon's word does, with no key pressed: a switch shown as off is off.
    #[test]
    fn each_machine_shows_the_directions_the_daemon_holds_and_follows_their_change() {
        let reaching = |name: &str| {
            let addresses = vec!["192.0.2.7:7300".parse().unwrap()];
            Some(Reached { name: name.to_owned(), addresses, off: false, agent_link: false })
        };
        let allowed = |name: &str| Some(Allowed { name: name.to_owned(), connected: false, last_connected: None });
        let listed = |machines| DaemonMessage::Machines { machines, codes: Vec::new() };
        let (app, _) = starting(100, 24, Start::Projects { agent: None });
        app.press("c");
        let tailnet = MachinesAnswer::Tailnet { devices: Vec::new(), own: Vec::new() };
        app.proxy().send(Answered { request: 1, answer: Ok(tailnet) }).unwrap();
        let mut machines = vec![
            Linked { reaches: reaching("framework"), allowed: None },
            Linked { reaches: reaching("mac-mini"), allowed: allowed("mac-mini") },
            Linked { reaches: None, allowed: allowed("hs420") },
        ];
        app.proxy().send(listed(machines.clone())).unwrap();
        let page = settled(&app);
        for _ in 0..3 {
            app.press("down");
        }
        app.press("enter");
        let opened = settled(&app);
        machines[2].reaches = reaching("hs420").map(|reached| Reached { agent_link: true, ..reached });
        app.proxy().send(listed(machines)).unwrap();
        let changed = settled(&app);

        let ways = [("framework", "this → it"), ("mac-mini", "both ways"), ("hs420", "it → this")];
        for (name, way) in ways {
            assert!(line(&page, name).trim_end().ends_with(way), "{name} is not {way}:\n{page}");
        }
        let on = |frame: &str, switch| {
            let shown = frame.lines().find(|shown| shown.contains(switch))?;
            shown.split(switch).nth(1)?.split_whitespace().next().map(str::to_owned)
        };
        let switches = |frame: &str| {
            (
                on(frame, "This machine reaches it"),
                on(frame, "It reaches this machine"),
                on(frame, "Agents here work there"),
            )
        };
        let (yes, no) = (Some("Yes".to_owned()), Some("No".to_owned()));
        assert_eq!(switches(&opened), (no, yes.clone(), None), "{opened}");
        assert_eq!(switches(&changed), (yes.clone(), yes.clone(), yes), "{changed}");
    }

    /// The row says how this machine can be reached only while the daemon that said it is there: once it is lost the
    /// row says it is not known, and Enter opens no choice, until a daemon says it again.
    #[test]
    fn how_this_machine_can_be_reached_shows_only_while_its_daemon_is_there() {
        let (app, _) = starting(100, 24, Start::Projects { agent: None });
        app.press("c");
        let allowed = Allowed { name: "hs420".to_owned(), connected: false, last_connected: None };
        let allowed = Linked { reaches: None, allowed: Some(allowed) };
        app.proxy().send(DaemonMessage::Machines { machines: vec![allowed], codes: Vec::new() }).unwrap();
        let said = |by| DaemonMessage::Reachability { by, listening: Vec::new() };
        app.proxy().send(said(ReachableBy::Nobody)).unwrap();
        let told = settled(&app);
        app.press("enter");
        let choosing = settled(&app);
        app.proxy().send(Disconnected { reason: "the daemon stopped".to_owned(), retrying: true }).unwrap();
        let lost = settled(&app);
        app.press("enter");
        let pressed = settled(&app);
        app.proxy().send(said(ReachableBy::Code)).unwrap();
        let again = settled(&app);

        let row =
            |frame: &str| line(frame, "Can be reached by").split("Can be reached by").nth(1).unwrap().trim().to_owned();
        assert_eq!(row(&told), "Nobody", "{told}");
        assert!(choosing.contains("○ Machines paired by code"), "{choosing}");
        assert_eq!((row(&lost), row(&pressed)), ("not yet told by the daemon".to_owned(), row(&lost)), "{pressed}");
        assert!(!pressed.contains("○ Machines paired by code"), "{pressed}");
        assert_eq!(row(&again), "Machines paired by code", "{again}");
    }
}
