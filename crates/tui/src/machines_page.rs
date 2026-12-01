//! The machines page, which c in the list shows in its place, as T3 Code's settings show the machines it links with:
//! this machine, how other machines can reach it, which enter there chooses among three, where its daemon listens
//! for them and where the group dials it, and each code it made that no machine has used yet, with the time it has
//! left, which enter there revokes, as T3 Code lists its pairing links not yet used; each other machine of its group,
//! once, with its addresses and how its link stands; and the devices on the tailnet signed in to Tailscale as this
//! machine's user that are not in the group, which the daemon reads from this machine's Tailscale as the page opens
//! and again on r, as it exchanges with every member of the group.
//!
//! The group is one, which every member holds alike: enter on a device adds it to the group with no code, and pairing
//! by code stays, for a machine not on the tailnet: p pairs with one by its address and code, or by a pairing link,
//! and a makes a code for one to pair with this one, shown until it is used, revoked, runs out, or the page is left.
//! Either way the other members learn of it from this one's daemon. Enter on a member opens it, with what this machine
//! alone holds of it: Switched on, T3 Code's switch of a saved environment: off, which is asked first, as the tasks
//! delegated there are told to stop, the machine stays a member and nothing here links to it, until it is switched on
//! again, which asks nothing. The view says whether a link stands between the two now, either way, or when one last
//! did, as T3 Code says of each client that reaches it. Remove from the group, asked first, removes the machine for
//! every member, which T3 Code's "Remove from this device" does for one device alone, since here every member holds
//! the one group.
//!
//! Under Agent links the page shows the group's agent links as a grid, T3 Code's peer links between environments: a
//! row for each machine whose agents start work, this one first, and a column for each machine they may work on, each
//! cell a switch of its own, the agent link from the row's machine to the column's, which lets that machine's agents
//! delegate there, apart from showing its threads here. A machine comes to be a member with each of its own off. The
//! cursor moves along a row with the left and right arrows. Turning one on asks nothing, and off, which is asked first,
//! stops agents of that machine starting more work there and leaves a task delegated there to run to its end. This
//! machine's row is what its daemon tells of its members. Every other row is what that member said when this machine's
//! daemon last asked it, which the page has it do for each member apart, so that each row shows as its member answers
//! and one slow to answer holds up no other: as the page opens, on r, and, every member, as one comes or goes, or comes
//! to be askable or stops being so, while the page is open, and as a switch of a row is turned, when the row becomes
//! what the member answered. A row has one request out at most, whose answer alone it takes: a turn of one of its
//! switches takes the place of a read, and no read is made of it while a turn is out, as the turn's answer is the row
//! as it then stands. A member that did not answer, cannot be dialed, is switched off here, or runs an earlier Lithium
//! has its row said not to be known, and why, with no switch to turn, as T3 Code says of an environment whose links it
//! cannot read.
//!
//! Each goes to this machine's daemon, which alone pairs and keeps the group, and knows a machine by its key, and
//! which tells the interface of every change, by whichever client or member, as
//! [`lithium_protocol::DaemonMessage::Machines`], and of how this machine can be reached, with where it listens, as
//! [`lithium_protocol::DaemonMessage::Reachability`]. What the page shows of a member, a switch, a link, a code, or of
//! how this machine can be reached, is what the daemon last told, never what the page asked, and where the daemon is
//! lost, what it keeps in memory alone, its codes and the links that stand, is said not to be known, as are the other
//! members' agent links.

use crate::fit::{columns, cut_end, one_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::link::{Answered, Disconnected};
use crate::machines::{
    self, ADDRESS_FAULT, THIS_MACHINE, clock, is_pairing_link, lasting, not_known, pairing_link, read_pairing_link,
};
use lithium_protocol::machines::{
    AgentLink, Held, MachinesAnswer, MachinesRequest, Member, PairingCode, ReachableBy, TailnetDevice, UnusedCode,
};
use opentui::input::{KeyCode, KeyEvent, KeyEventKind, Modifiers};
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};

/// What the user chose on the page.
#[derive(Debug, PartialEq, Eq)]
pub enum Chosen {
    Back,
    /// To ask this machine's daemon each request, numbered, whose answer the page is to be given.
    Ask(Vec<(u64, MachinesRequest)>),
}

/// A row of the page the cursor can be on, by what it shows, so that the cursor stays on it however the lists change
/// around it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    /// How this machine can be reached, the first row.
    Reachable,
    /// A code not yet used, by the number the daemon lists it by.
    Code(u64),
    /// A member, by the name the daemon knows it by, which no other member has there and which it never changes.
    Member(String),
    /// A row of the grid of agent links: the machine whose agents they are, a member by its name or this machine where
    /// `None`.
    Agents(Option<String>),
    /// A device on the tailnet not in the group, by the address the daemon dials it at, its first, which is its own
    /// on the tailnet as its name need not be.
    Device(IpAddr),
}

/// A row of a member's view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Switch {
    /// Whether it is switched on here.
    On,
    /// Removes it from the group, for every member.
    Remove,
}

/// The rows of a member's view, in the order they show.
const SWITCHES: [Switch; 2] = [Switch::On, Switch::Remove];

/// The most columns a machine's name takes in the grid of agent links, where they all fit.
const GRID_NAME: usize = 16;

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
    /// Whether to turn off the agent link from the first machine to the second, each a member by its name or this
    /// machine where `None`, which ctrl+y confirms.
    StopAgents(Option<String>, Option<String>),
    /// Whether to let no machine reach this one, which ends the links the other members hold to it, and which ctrl+y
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

/// Why a row of the grid of agent links shows no switch.
enum Unshown {
    /// Its machine is being asked, for the first time since the page opened.
    Asking,
    /// What its machine holds is not known, for this reason, in words that follow "not known: ".
    NotKnown(String),
}

/// A member's row of agent links, as the page holds it while it is open.
#[derive(Default)]
struct Heard {
    /// The one request of the row yet to be answered, if any, whose answer alone the row takes. A set takes the place
    /// of a read, and no read is made while a set is out, as the set's answer is the row as it stands after it: so no
    /// answer from before a set ever stands over the set's, whichever comes first.
    out: Option<Out>,
    /// The row as the daemon last answered for it, which is as the member said when asked, or why the daemon could
    /// not ask, once it has answered since the page opened or the member came to be listed.
    held: Option<Result<Held, String>>,
}

/// A request of a member's row of agent links, by its number.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Out {
    Read(u64),
    Set(u64),
}

impl Out {
    fn number(self) -> u64 {
        match self {
            Out::Read(number) | Out::Set(number) => number,
        }
    }
}

/// The tailnet as the daemon last listed it: the devices of this machine's user.
struct Tailnet {
    devices: Vec<TailnetDevice>,
}

pub struct MachinesPage {
    pub view: View,
    rows: View,
    notice: Text,
    prompt: Text,
    keys: Text,
    /// What the keys line names, which the keys view lists whole.
    pub named: KeysLine,
    /// Each other member of the group, as the daemon last told, once it has.
    members: Option<Vec<Member>>,
    /// Where the group dials this machine, as the daemon last told.
    dialed_at: Vec<SocketAddr>,
    /// The codes yet to be used, as the daemon last told them.
    codes: Vec<UnusedCode>,
    /// Whether the daemon has been lost since it last told the group, so that what it keeps in memory alone, its codes
    /// and the links that stand, is not known.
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
    /// Each member's row of agent links, by the member's name, while the page is open, and `None` while it is not, or
    /// since the daemon was lost. A read of a row waits apart from `waiting` and from every other, as `listing` does,
    /// since a member may be slow to answer. This machine's own row is taken from `members` instead, which the daemon
    /// tells as it changes.
    heard: Option<HashMap<String, Heard>>,
    cursor: Option<Row>,
    /// The machine whose column the cursor is on while it is on a row of the grid: a member by its name, or this
    /// machine where `None`, which gives way to the first switch of the row where the row has none there.
    column: Option<String>,
    /// The member whose view shows, by its name, and the row of the view the cursor is on.
    opened: Option<(String, Switch)>,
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
const PAGE_KEYS: &[Hint] = &[Hint::own("p", "pair by code"), Hint::own("a", "make a code"), Hint::own("r", "refresh")];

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
            members: None,
            dialed_at: Vec::new(),
            codes: Vec::new(),
            lost: false,
            now: 0,
            reachable: None,
            tailnet: None,
            listing: None,
            heard: None,
            cursor: None,
            column: None,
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
    /// tailnet's devices and the agent links yet to be listed, which the daemon is to be asked for as it exchanges
    /// with every member.
    pub fn open(&mut self) -> Option<Chosen> {
        (self.asking, self.code, self.said, self.tailnet, self.opened) = (None, None, None, None, None);
        (self.choosing, self.refused, self.heard, self.column) = (None, None, None, None);
        self.cursor = self.rows_in_order().into_iter().next();
        self.view.visible(true);
        self.refresh()
    }

    /// Shows the page again as it was, as when what covered it goes.
    pub fn show(&mut self) {
        self.view.visible(true);
    }

    pub fn hide(&mut self) {
        self.view.visible(false);
    }

    /// Takes the other members of the group, where the group dials this machine, and the codes yet to be used, as the
    /// daemon now has them, keeping the cursor on its member where that is still listed, and on a device just added,
    /// which is listed as a member now. The code shown goes once the daemon no longer lists it, as it has then been
    /// used or revoked. A member's view closes once it is no longer listed, and a question about a member goes, said to
    /// have, once anything of it the view switches changes, so that what is confirmed is always asked of the member as
    /// it shows. Where a member comes or goes while the page is open, or comes to be askable or stops being so, switched
    /// on here and dialable, every member is asked for its agent links again, as the page asks as it opens, since a
    /// row may hold a link to the one that came, a name that went may come to name another machine, and a row not
    /// known for want of being askable can now be known: which this says.
    pub fn listed(
        &mut self,
        members: Vec<Member>,
        dialed_at: Vec<SocketAddr>,
        codes: Vec<UnusedCode>,
    ) -> Option<Chosen> {
        self.code.take_if(|made| !codes.iter().any(|code| code.id == made.id));
        if let Some(Row::Device(ip)) = self.cursor
            && let Some(member) = members.iter().find(|member| member_at(member, ip))
        {
            self.cursor = Some(Row::Member(member.name.clone()));
        }
        let listed = |name: &str| members.iter().find(|member| member.name == name);
        if let (Some((Asking::TurnOff(..), _)), Some((name, _))) = (&self.asking, &self.opened) {
            let unchanged = |(now, before): (&Member, &Member)| {
                SWITCHES.into_iter().all(|switch| is_on(now, switch) == is_on(before, switch))
            };
            if !listed(name).zip(self.member(name)).is_some_and(unchanged) {
                self.asking = None;
                let said = format!("{name} changed meanwhile, so nothing was done: ask again of what shows now.");
                self.said = Some((said, true));
            }
        }
        self.opened.take_if(|(name, _)| listed(name).is_none());
        // Who is a member, and whether the daemon can ask each, as switched on here and dialable.
        let askable = |members: &[Member]| {
            members
                .iter()
                .map(|member| (member.name.clone(), !member.off && member.can_be_dialed()))
                .collect::<Vec<_>>()
        };
        let changed = self.members.as_deref().map(askable) != Some(askable(&members));
        self.keeping_cursor(|page| {
            (page.members, page.dialed_at, page.codes, page.lost) = (Some(members), dialed_at, codes, false);
        });
        self.still_asked();
        (self.listed_since_asked, self.settling) = (true, false);
        let asks = if changed { self.ask_agent_links() } else { Vec::new() };
        (!asks.is_empty()).then_some(Chosen::Ask(asks))
    }

    /// Lets go of the question whether to turn off an agent link once that link no longer shows as on, saying so, so
    /// that what is confirmed is always asked of the link as it shows.
    fn still_asked(&mut self) {
        if let Some((Asking::StopAgents(from, to), _)) = &self.asking
            && self.cell(from, to) != Some(true)
        {
            let said = "That agent link changed meanwhile, so nothing was done: ask again of what shows now.";
            (self.asking, self.said) = (None, Some((said.to_owned(), true)));
        }
    }

    /// Takes how this machine can be reached, `by`, and where the daemon listens, `listening`, as the daemon now has
    /// them.
    pub fn reached(&mut self, by: ReachableBy, listening: Vec<SocketAddr>) {
        self.reachable = Some((by, listening));
        (self.reached_since_asked, self.settling) = (true, false);
    }

    /// Takes it that this machine's daemon is lost, so that how this machine can be reached, its codes, the links that
    /// stand, and the group's agent links are not known until a daemon says them again: the choice closes, a question
    /// to confirm goes, and a request waiting on an answer is given up, said to have been.
    pub fn daemon_lost(&mut self) {
        (self.reachable, self.choosing, self.refused) = (None, None, None);
        self.keeping_cursor(|page| (page.lost, page.heard) = (true, None));
        if matches!(
            self.asking,
            Some((Asking::TurnOff(..) | Asking::StopAgents(..) | Asking::Nobody | Asking::Revoke(..), _))
        ) {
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

    /// Asks the daemon for the tailnet's devices, and to exchange with every member, and for each member's agent
    /// links, the tailnet's unless it has yet to answer the last time it was asked.
    fn refresh(&mut self) -> Option<Chosen> {
        let mut asks = Vec::new();
        if self.listing.is_none() {
            self.asked += 1;
            self.listing = Some(self.asked);
            asks.push((self.asked, MachinesRequest::Refresh));
        }
        self.heard.get_or_insert_default();
        asks.extend(self.ask_agent_links());
        (!asks.is_empty()).then_some(Chosen::Ask(asks))
    }

    /// The requests for the agent links of every member listed but one whose row has a set out, each numbered and in
    /// the place of a read out of its row, letting go of the row of each machine no longer listed, if the page is open.
    fn ask_agent_links(&mut self) -> Vec<(u64, MachinesRequest)> {
        let Some(heard) = &mut self.heard else { return Vec::new() };
        let names: Vec<String> = self.members.iter().flatten().map(|member| member.name.clone()).collect();
        heard.retain(|name, _| names.contains(name));
        let mut asks = Vec::new();
        for name in names {
            let row = heard.entry(name.clone()).or_default();
            if !matches!(row.out, Some(Out::Set(_))) {
                self.asked += 1;
                row.out = Some(Out::Read(self.asked));
                asks.push((self.asked, MachinesRequest::AgentLinks { machine: Some(name) }));
            }
        }
        asks
    }

    /// Takes the answer to what was asked, if it is to the request the page waits on.
    pub fn answered(&mut self, app: &App, Answered { request, answer }: Answered) {
        if self.listing.take_if(|waits_on| *waits_on == request).is_some() {
            let listed = match answer {
                Ok(MachinesAnswer::Tailnet { devices }) => Ok(Tailnet { devices }),
                Err(reason) | Ok(MachinesAnswer::Refused { reason } | MachinesAnswer::Unreachable { reason }) => {
                    Err(reason)
                }
                Ok(_) => Err("the daemon answered with what was not asked".to_owned()),
            };
            self.keeping_cursor(|page| page.tailnet = Some(listed));
            return;
        }
        let read = self.heard.iter().flatten().find(|(_, row)| row.out == Some(Out::Read(request)));
        if let Some(name) = read.map(|(name, _)| name.clone()) {
            let held = match answer {
                Ok(MachinesAnswer::AgentLinks(row)) if row.machine.as_ref() == Some(&name) => Ok(row.held),
                Err(reason) | Ok(MachinesAnswer::Refused { reason } | MachinesAnswer::Unreachable { reason }) => {
                    Err(shown_reason(app, &reason))
                }
                Ok(_) => Err("the daemon answered with what was not asked".to_owned()),
            };
            self.answered_row(request, name, Some(held));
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
            MachinesRequest::Pair { .. } | MachinesRequest::PairTailnet { .. } => "add it to the group",
            MachinesRequest::Switch { on: true, .. } => "switch it on",
            MachinesRequest::Switch { on: false, .. } => "switch it off",
            MachinesRequest::SetAgentLink { on: true, .. } => "turn the agent link on",
            MachinesRequest::SetAgentLink { on: false, .. } => "turn the agent link off",
            MachinesRequest::Revoke { .. } => "revoke the code",
            _ => "remove it from the group",
        };
        if let MachinesRequest::SetAgentLink { from: Some(name), .. } = &asked {
            let held = match &answer {
                Ok(MachinesAnswer::AgentLinks(row)) if row.machine.as_ref() == Some(name) => Some(Ok(row.held.clone())),
                _ => None,
            };
            self.answered_row(request, name.clone(), held);
        }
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
            (MachinesRequest::SetAgentLink { from, to, on }, Ok(MachinesAnswer::AgentLinks(row)))
                if row.machine == from =>
            {
                let said = machines::agent_link_set(&row, to.as_deref(), on);
                // This machine's row shows as the daemon tells its members, which it has yet to do; a member's row
                // took the answer above.
                if row.machine.is_none() {
                    self.settling = !self.listed_since_asked;
                }
                Some(match said {
                    Ok(said) => (said, false),
                    Err(why) => failed(doing, &why),
                })
            }
            (asked, Ok(MachinesAnswer::Done)) => {
                self.settling = changed && !self.listed_since_asked;
                machines::done(&asked).map(|said| (said, false))
            }
            (MachinesRequest::PairTailnet { .. }, Ok(MachinesAnswer::Paired { name, address })) => {
                self.settling = !self.listed_since_asked;
                Some((machines::paired(&name, address), false))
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
            && !matches!(asking, Asking::TurnOff(..) | Asking::StopAgents(..) | Asking::Nobody | Asking::Revoke(..))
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
            () if key.matches("escape") => {
                // Left, the page asks no member that comes to be listed until it opens again.
                self.heard = None;
                return Some(Chosen::Back);
            }
            () if key.matches("up") => self.cursor = rows.get(at.saturating_sub(1)).cloned(),
            () if key.matches("down") => self.cursor = rows.get((at + 1).min(rows.len().saturating_sub(1))).cloned(),
            () if key.matches("left") || key.matches("right") => {
                if let Some(Row::Agents(from)) = &self.cursor {
                    let switches = self.switches(from);
                    let at = self.column_of(from).and_then(|on| switches.iter().position(|to| *to == on));
                    let to = match (at, key.matches("left")) {
                        (Some(at), true) => switches.get(at.saturating_sub(1)),
                        (Some(at), false) => switches.get((at + 1).min(switches.len().saturating_sub(1))),
                        (None, _) => None,
                    };
                    if let Some(to) = to {
                        self.column = to.clone();
                    }
                }
            }
            () if key.kind == KeyEventKind::Repeat => {}
            () if key.matches("r") => return self.refresh(),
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
                Some(Row::Member(name)) if self.member(&name).is_some() => self.opened = Some((name, Switch::On)),
                Some(Row::Agents(from)) => return self.turn_agents(from),
                Some(Row::Device(address)) => {
                    let device = address.to_string();
                    return Some(self.ask(MachinesRequest::PairTailnet { device, name: None, port: None }));
                }
                _ => {}
            },
            () => {}
        }
        None
    }

    /// Acts on `key` while a member's view shows: escape goes back to the list, on the member, and enter turns the
    /// switch the cursor is on.
    fn view_key(&mut self, key: &KeyEvent) -> Option<Chosen> {
        let (named, on) = self.opened.clone()?;
        let at = SWITCHES.iter().position(|switch| *switch == on).unwrap_or(0);
        let moved = |to: usize| SWITCHES[to.min(SWITCHES.len() - 1)];
        match () {
            () if key.matches("escape") => {
                self.opened = None;
                self.cursor = Some(Row::Member(named));
            }
            () if key.matches("up") => self.opened = Some((named, moved(at.saturating_sub(1)))),
            () if key.matches("down") => self.opened = Some((named, moved(at + 1))),
            () if key.kind == KeyEventKind::Repeat => {}
            () if key.matches("r") => return self.refresh(),
            () if self.busy() => {}
            () if key.matches("p") || key.matches("a") => {
                (self.opened, self.cursor) = (None, Some(Row::Member(named)));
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
    /// the other members hold to it.
    fn reach_by(&mut self, by: ReachableBy) -> Option<Chosen> {
        if self.reachable.as_ref()?.0 == by {
            return None;
        }
        if by == ReachableBy::Nobody && self.members.as_ref().is_some_and(|members| !members.is_empty()) {
            self.asking = Some((Asking::Nobody, String::new()));
            return None;
        }
        Some(self.ask(MachinesRequest::SetReachability { by }))
    }

    /// Turns `switch` of the member shown: off, once confirmed, by switching it off, which tells the tasks delegated
    /// there to stop, or by removing it from the group; or on, at once.
    fn turn(&mut self, switch: Switch) -> Option<Chosen> {
        let member = self.shown()?;
        let name = member.name.clone();
        let request = match switch {
            Switch::On => MachinesRequest::Switch { name, on: member.off },
            Switch::Remove => MachinesRequest::Forget { name },
        };
        if is_on(member, switch) {
            self.asking = Some((Asking::TurnOff(switch, request), String::new()));
            return None;
        }
        Some(self.ask(request))
    }

    /// Turns the agent link the cursor is on in the row of `from`: on, at once, or off, once confirmed.
    fn turn_agents(&mut self, from: Option<String>) -> Option<Chosen> {
        let to = self.column_of(&from)?;
        if self.cell(&from, &to)? {
            self.asking = Some((Asking::StopAgents(from, to), String::new()));
            return None;
        }
        Some(self.ask(MachinesRequest::SetAgentLink { from, to, on: true }))
    }

    /// Acts on `key` while the page asks for something: enter takes what was typed, or says why not and asks again,
    /// escape stops asking, and other keys type; turning a switch off is confirmed by ctrl+y alone, which is never
    /// text, and any other key leaves it on, but a key held down, which asked it.
    fn typed(&mut self, key: &KeyEvent) -> Option<Chosen> {
        let (asking, typed) = self.asking.as_mut()?;
        let confirmed = match asking {
            Asking::TurnOff(_, off) => Some(off.clone()),
            Asking::StopAgents(from, to) => {
                Some(MachinesRequest::SetAgentLink { from: from.clone(), to: to.clone(), on: false })
            }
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
                    Asking::TurnOff(..) | Asking::StopAgents(..) | Asking::Nobody | Asking::Revoke(..) => {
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

    /// Numbers `asked`, and waits on its answer, which a set of a member's agent link is the one request out of its row.
    fn ask(&mut self, asked: MachinesRequest) -> Chosen {
        self.asked += 1;
        if let MachinesRequest::SetAgentLink { from: Some(name), .. } = &asked
            && let Some(row) = self.heard.as_mut().and_then(|heard| heard.get_mut(name))
        {
            row.out = Some(Out::Set(self.asked));
        }
        self.waiting = Some((self.asked, asked.clone()));
        (self.listed_since_asked, self.reached_since_asked, self.refused) = (false, false, None);
        Chosen::Ask(vec![(self.asked, asked)])
    }

    /// Takes the answer to `request` of the row of the member `name`, where the page is open and that is the request
    /// out of the row: the row is then out of nothing, and shows `held`, the agent links as the daemon answered for
    /// them, or why it could not ask, where given, or else, as for a set that failed, what it showed.
    fn answered_row(&mut self, request: u64, name: String, held: Option<Result<Held, String>>) {
        let row = self.heard.as_mut().and_then(|heard| heard.get_mut(&name));
        if let Some(row) = row.filter(|row| row.out.map(Out::number) == Some(request)) {
            row.out = None;
            if held.is_some() {
                row.held = held;
            }
        }
        self.still_asked();
    }

    /// The machines of the grid of agent links, in the order its rows and its columns show them: this machine, as
    /// `None`, then each member by its name, as the daemon lists them.
    fn machines(&self) -> Vec<Option<String>> {
        let members = self.members.iter().flatten().map(|member| Some(member.name.clone()));
        std::iter::once(None).chain(members).collect()
    }

    /// The agent links of `from` that show, as its machine last said them, or why none show.
    fn agent_links(&self, from: &Option<String>) -> Result<Vec<AgentLink>, Unshown> {
        let Some(name) = from else {
            return match (&self.members, self.lost) {
                (Some(members), false) => Ok(members
                    .iter()
                    .map(|member| AgentLink { to: Some(member.name.clone()), on: member.agent_link })
                    .collect()),
                _ => Err(Unshown::NotKnown("not yet told by the daemon".to_owned())),
            };
        };
        let row = self.heard.as_ref().and_then(|heard| heard.get(name));
        match row.map(|row| (&row.held, matches!(row.out, Some(Out::Read(_))))) {
            Some((Some(Ok(Held::Known { links })), _)) => Ok(links.clone()),
            Some((Some(Ok(Held::NotKnown { why })), _)) => Err(Unshown::NotKnown(not_known(*why).to_owned())),
            Some((Some(Err(reason)), _)) => Err(Unshown::NotKnown(reason.clone())),
            Some((None, true)) => Err(Unshown::Asking),
            Some((None, false)) | None => Err(Unshown::NotKnown("not asked, as r does".to_owned())),
        }
    }

    /// Whether the agent link from `from` to `to` shows as on, if it shows as a switch at all.
    fn cell(&self, from: &Option<String>, to: &Option<String>) -> Option<bool> {
        self.agent_links(from).ok()?.into_iter().find(|link| link.to == *to).map(|link| link.on)
    }

    /// The machines whose column shows a switch in the row of `from`, in the order they show.
    fn switches(&self, from: &Option<String>) -> Vec<Option<String>> {
        self.machines().into_iter().filter(|to| self.cell(from, to).is_some()).collect()
    }

    /// The column the cursor is on in the row of `from`: the one it was last moved to, where the row shows a switch
    /// there, or else the row's first switch, if it has any.
    fn column_of(&self, from: &Option<String>) -> Option<Option<String>> {
        let switches = self.switches(from);
        switches.iter().find(|to| **to == self.column).or(switches.first()).cloned()
    }

    /// The member the daemon knows as `name`, if it is listed.
    fn member(&self, name: &str) -> Option<&Member> {
        self.members.as_ref()?.iter().find(|member| member.name == name)
    }

    /// The member whose view shows, if one does.
    fn shown(&self) -> Option<&Member> {
        self.opened.as_ref().and_then(|(name, _)| self.member(name))
    }

    /// The rows the cursor can be on in the list, in the order they show.
    fn rows_in_order(&self) -> Vec<Row> {
        let Some(members) = &self.members else { return Vec::new() };
        let codes = self.unused().map(|code| Row::Code(code.id));
        let grid = if members.is_empty() { Vec::new() } else { self.machines().into_iter().map(Row::Agents).collect() };
        let members = members.iter().map(|member| Row::Member(member.name.clone()));
        let devices = self.outside().filter_map(|device| device.addresses.first().copied().map(Row::Device));
        [Row::Reachable].into_iter().chain(codes).chain(members).chain(grid).chain(devices).collect()
    }

    /// The tailnet's devices as the daemon last listed them, if it could, but those of a member: one the group dials
    /// at an address of the device's, or that the daemon named as a member when it listed the devices and still lists.
    /// A member that listens nowhere the group knows of and that the daemon did not name, if any, is listed as a
    /// device too, as nothing tells which device it is.
    fn outside(&self) -> impl Iterator<Item = &TailnetDevice> {
        let members = self.members.as_deref().unwrap_or_default();
        let devices = self.tailnet.as_ref().and_then(|listed| listed.as_ref().ok());
        let devices = devices.map_or(&[][..], |tailnet| &tailnet.devices);
        let of_member = |device: &TailnetDevice| {
            members.iter().any(|member| {
                device.member.as_ref() == Some(&member.name) || device.addresses.iter().any(|ip| member_at(member, *ip))
            })
        };
        devices.iter().filter(move |device| !of_member(device))
    }

    /// The keys that work now, the most important first.
    fn keys_now(&self) -> Vec<Hint> {
        match &self.asking {
            Some((Asking::TurnOff(switch, _), _)) => {
                let turns = match switch {
                    Switch::Remove => "remove",
                    Switch::On => "switch off",
                };
                return vec![Hint::own("ctrl+y", turns), Hint::own("any other key", "keeps it")];
            }
            Some((Asking::StopAgents(..), _)) => {
                return vec![Hint::own("ctrl+y", "turn off"), Hint::own("any other key", "keeps it")];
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
        if !self.busy() && self.members.is_some() {
            match (&self.opened, self.shown()) {
                (Some((_, switch)), Some(member)) => {
                    let does = match switch {
                        Switch::Remove => "remove",
                        Switch::On if is_on(member, *switch) => "switch off",
                        Switch::On => "switch on",
                    };
                    keys.push(Hint::own("enter", does));
                }
                _ => match &self.cursor {
                    Some(Row::Reachable) if self.reachable.is_some() => keys.push(Hint::own("enter", "choose")),
                    Some(Row::Reachable) => {}
                    Some(Row::Code(_)) => keys.push(Hint::own("enter", "revoke")),
                    Some(Row::Member(_)) => keys.push(Hint::own("enter", "open")),
                    Some(Row::Agents(from)) => {
                        let on = self.column_of(from).and_then(|to| self.cell(from, &to));
                        if let Some(on) = on {
                            keys.push(Hint::own("enter", if on { "turn off" } else { "turn on" }));
                            keys.push(Hint::own("←→", "column"));
                        }
                    }
                    Some(Row::Device(_)) => keys.push(Hint::own("enter", "add")),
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
                    "Let nobody reach this machine? The other machines of its group lose their links to it, and can no \
                     longer dial it."
                        .to_owned(),
                );
            }
            Asking::Revoke(id, name) => {
                let name = one_line(app, name);
                return Some(format!("Revoke code {id} for {name}? No machine can pair with it then."));
            }
            Asking::StopAgents(from, to) => {
                let agents = from
                    .as_deref()
                    .map_or_else(|| "agents here".to_owned(), |from| format!("agents on {}", one_line(app, from)));
                let to = to.as_deref().map_or_else(|| "this machine".to_owned(), |to| one_line(app, to));
                return Some(format!(
                    "Stop {agents} starting work on {to}? A task delegated there already runs to its end."
                ));
            }
            Asking::TurnOff(switch, _) => {
                let shown = self.shown();
                let name = one_line(app, shown.map_or("", |member| &member.name));
                return Some(match switch {
                    Switch::On => format!(
                        "Switch off {name}? Tasks delegated there from this machine are told to stop, and its \
                         threads no longer show here."
                    ),
                    Switch::Remove => {
                        let removes = format!(
                            "Remove {name} from the group? It is removed for every machine in the group, each link to \
                             it ends, and it keeps a group of itself alone."
                        );
                        // T3 Code's hint, where the member is switched on.
                        match shown.is_some_and(|member| is_on(member, Switch::On)) {
                            true => format!("{removes} Switch it off instead to keep it."),
                            false => removes,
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
        let confirming = matches!(
            self.asking,
            Some((Asking::TurnOff(..) | Asking::StopAgents(..) | Asking::Nobody | Asking::Revoke(..), _))
        );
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
        match (&self.members, self.shown(), self.choosing) {
            (None, _, _) => lines.said("Asking the daemon which machines are in this machine's group.", 0),
            (Some(_), _, Some(on)) => self.choice_lines(&mut lines, on),
            (Some(_), Some(member), None) => self.view_lines(&mut lines, member, &down),
            (Some(members), None, None) => self.list_lines(&mut lines, members, &down),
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
    fn list_lines<'a>(&self, lines: &mut Lines, members: &[Member], down: &impl Fn(&str) -> Option<&'a Disconnected>) {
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
                let listens = addresses_or(listening, "nowhere");
                lines.add(None, &[("    Listens for other machines at".to_owned(), muted), (listens, None)], None);
            }
            None => lines.add(chosen, &[(label, None), ("not yet told by the daemon".to_owned(), muted)], None),
        }
        if !members.is_empty() {
            let dialed = addresses_or(&self.dialed_at, "nowhere it knows of");
            let label = format!("    {}", pad(app, "Dialed by the group at", LABEL));
            lines.add(None, &[(label, muted), (dialed, None)], None);
        }
        for code in self.unused() {
            let chosen = Some(self.cursor == Some(Row::Code(code.id)));
            let label = pad(app, &format!("Code {} for {}", code.id, one_line(app, &code.name)), LABEL);
            let left = format!("not yet used, expires in {}", lasting(code.expires - self.now));
            lines.add(chosen, &[(label, None), (left, muted)], None);
        }
        lines.text("");
        lines.text("In the group");
        let named: Vec<[String; 2]> =
            members.iter().map(|member| [one_line(app, &member.name), addresses_or(&member.addresses, "")]).collect();
        let widths = [0, 1].map(|column| named.iter().map(|cells| columns(app, &cells[column])).max().unwrap_or(0));
        for (member, [name, addresses]) in members.iter().zip(named) {
            let chosen = self.cursor.as_ref() == Some(&Row::Member(member.name.clone()));
            let disconnected = down(&member.name);
            let (word, color) = stands(self.theme, member, disconnected);
            let why = disconnected.map(|disconnected| format!(": {}", shown_reason(app, &disconnected.reason)));
            let parts = [
                (pad(app, &name, widths[0]), None),
                (pad(app, &addresses, widths[1]), muted),
                (word + &why.unwrap_or_default(), color),
            ];
            lines.add(Some(chosen), &parts, None);
        }
        if members.is_empty() {
            lines.said("None yet: enter on a device below adds it to the group, and p pairs with one by code.", 4);
        } else {
            self.grid_lines(lines);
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
                    let pair = format!(
                        "On {name}, pair with a pairing link, or with an address of {} and the code.",
                        addresses_or(listening, "")
                    );
                    lines.said(&pair, 0);
                }
            }
            lines.said(&format!("Expires in {}", lasting(listed.expires - self.now)), 0);
        }
        lines.text("");
        let again =
            (self.listing.is_some() && self.tailnet.is_some()).then(|| ("asking Tailscale again".to_owned(), muted));
        let heading = [("On your tailnet, not in the group".to_owned(), None)].into_iter().chain(again);
        lines.add(None, &heading.collect::<Vec<_>>(), None);
        match &self.tailnet {
            None => lines.said("Asking Tailscale for this machine's devices.", 4),
            Some(Err(reason)) => {
                lines.said(&format!("{}: r asks again, and p pairs by code.", shown_reason(app, reason)), 4)
            }
            Some(Ok(_)) => {
                let devices: Vec<&TailnetDevice> = self.outside().collect();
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
                    lines.said("None: every other device signed in to Tailscale as your user is in the group.", 4);
                }
            }
        }
    }

    /// Adds the grid of agent links to `lines`: a heading, a line naming the machine of each column, and a row for each
    /// machine whose agents they are, its switches, or what it says in their place, and a line saying what a row not
    /// known means, where one is.
    fn grid_lines(&self, lines: &mut Lines) {
        let (app, muted) = (lines.app, Some(self.theme.muted));
        lines.text("");
        let again =
            self.heard.iter().flatten().any(|(_, row)| matches!(row.out, Some(Out::Read(_))) && row.held.is_some());
        let again = again.then(|| ("asking again".to_owned(), muted));
        let note = "agents of each machine at the left may start work on each one marked Yes".to_owned();
        let heading = [("Agent links".to_owned(), None), (note, muted)].into_iter().chain(again);
        lines.add(None, &heading.collect::<Vec<_>>(), None);
        let machines = self.machines();
        // Each name as wide as the most that lets every column fit, and no wider than GRID_NAME.
        let room = lines.inside.saturating_sub(4 + 3 * machines.len());
        let widest = (room / (machines.len() + 1)).clamp(3, GRID_NAME);
        let names: Vec<String> =
            machines.iter().map(|machine| cut_end(app, &one_line(app, named(machine)), widest)).collect();
        let label = names.iter().map(|name| columns(app, name)).max().unwrap_or(0);
        let widths: Vec<usize> = names.iter().map(|name| columns(app, name).max(3)).collect();
        let header = std::iter::once(pad(app, "", label))
            .chain(names.iter().zip(&widths).map(|(name, width)| pad(app, name, *width)));
        lines.add(Some(false), &header.map(|name| (name, muted)).collect::<Vec<_>>(), None);
        let mut not_known = false;
        for (from, name) in machines.iter().zip(&names) {
            let row = Row::Agents(from.clone());
            let chosen = self.cursor.as_ref() == Some(&row);
            let mut parts = vec![(pad(app, name, label), None)];
            let mut marked = None;
            match self.agent_links(from) {
                Ok(links) => {
                    let column = chosen.then(|| self.column_of(from)).flatten();
                    for (to, width) in machines.iter().zip(&widths) {
                        let on = links.iter().find(|link| link.to == *to).map(|link| link.on);
                        let cell = match on {
                            _ if to == from => ("", None),
                            Some(true) => ("Yes", None),
                            Some(false) => ("No", None),
                            None => ("-", muted),
                        };
                        if on.is_some() && column.as_ref() == Some(to) {
                            marked = Some(parts.len());
                        }
                        parts.push((pad(app, cell.0, *width), cell.1));
                    }
                }
                Err(Unshown::Asking) => parts.push(("asking".to_owned(), muted)),
                Err(Unshown::NotKnown(why)) => {
                    not_known = true;
                    parts.push((format!("not known: {why}"), muted));
                }
            }
            lines.marked(Some(chosen), &parts, marked);
        }
        if not_known {
            lines.said(
                "A row not known is a machine this one could not ask just now, so no switch of it shows or can be \
                 turned from here: r asks again.",
                4,
            );
        }
    }

    /// Adds the lines of the choice of how this machine can be reached to `lines`, the cursor on `on`: each value, the
    /// one in force marked, with what it lets in, and why the daemon refused it, where it last did.
    fn choice_lines(&self, lines: &mut Lines, on: ReachableBy) {
        let muted = Some(self.theme.muted);
        let (now, listening) = self.reachable.as_ref().map_or((None, &[][..]), |(by, at)| (Some(*by), &at[..]));
        let listens = match listening {
            [] => "listens nowhere".to_owned(),
            addresses => format!("listens at {}", addresses_or(addresses, "")),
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

    /// Adds the lines of the view of `member` to `lines`: what it is and how its link stands, and a row for each of
    /// its switches, saying what it means.
    fn view_lines<'a>(&self, lines: &mut Lines, member: &Member, down: &impl Fn(&str) -> Option<&'a Disconnected>) {
        let (app, muted) = (lines.app, Some(self.theme.muted));
        let name = one_line(app, &member.name);
        let disconnected = down(&member.name);
        let addresses = member.can_be_dialed().then(|| (addresses_or(&member.addresses, ""), muted));
        let heading =
            [(name.clone(), None)].into_iter().chain(addresses).chain([stands(self.theme, member, disconnected)]);
        lines.add(None, &heading.collect::<Vec<_>>(), None);
        if let Some(disconnected) = disconnected {
            lines.said(&shown_reason(app, &disconnected.reason), 0);
        }
        lines.said(&self.connected(member), 0);
        if !member.can_be_dialed() {
            lines.said(
                &format!(
                    "{name} listens nowhere the group knows of, so no machine dials it: it links to the others where \
                     it can, and learns of the group as it does."
                ),
                0,
            );
        } else if member.listens_nowhere {
            lines.said(
                &format!(
                    "{name} says it can be reached by nobody: its daemon listens nowhere, so a link to it is refused \
                     until it lets machines in again."
                ),
                0,
            );
        }
        if let Some(unreached) = self.unreached(&name) {
            lines.said(&unreached, 0);
        }
        lines.text("");
        for switch in SWITCHES {
            let (title, means) = match switch {
                Switch::On => {
                    let means = match is_on(member, switch) {
                        true => "off keeps it in the group, and links nothing here to it until it is switched on",
                        false => "in the group, but not linked from here: no threads shown, no agent works there",
                    };
                    ("Switched on", means)
                }
                Switch::Remove => ("Remove from the group", "for every machine in the group"),
            };
            let mut parts = vec![(pad(app, title, 24), None)];
            if switch != Switch::Remove {
                parts.push((pad(app, if is_on(member, switch) { "Yes" } else { "No" }, 3), None));
            }
            parts.push((means.to_owned(), muted));
            let chosen = self.opened.as_ref().is_some_and(|(_, on)| *on == switch);
            lines.add(Some(chosen), &parts, None);
        }
    }

    /// What the daemon last said of the links between `member` and this machine, either way, as T3 Code says of a
    /// client: that one stands now, and for how long, or when one last did, or that none has yet.
    fn connected(&self, member: &Member) -> String {
        match (member.connected, member.last_connected) {
            _ if self.lost => "Not yet told by the daemon whether it is connected".to_owned(),
            (true, Some(since)) => format!("Connected for {}", lasting(self.now.saturating_sub(since))),
            (true, None) => "Connected".to_owned(),
            (false, Some(at)) => format!("Last connected at {}", clock(at)),
            (false, None) => "Not connected yet".to_owned(),
        }
    }

    /// Why `name`, a member, cannot reach this machine now, as the daemon last said how this machine can be reached
    /// and where it listens, if it cannot.
    fn unreached(&self, name: &str) -> Option<String> {
        match &self.reachable {
            Some((ReachableBy::Nobody, _)) => Some(format!(
                "Nothing can reach this machine while Can be reached by, the page's first row, is Nobody: {name} stays \
                 in the group, and links again once machines can."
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
        self.line(chosen, parts, right, None);
    }

    /// Adds a line of `parts` as [`Self::add`] does, with no right end, the part at `marked`, if any, shown as the one
    /// the cursor is on within the line.
    fn marked(&mut self, chosen: Option<bool>, parts: &[Part], marked: Option<usize>) {
        self.line(chosen, parts, None, marked);
    }

    fn line(&mut self, chosen: Option<bool>, parts: &[Part], right: Option<Part>, marked: Option<usize>) {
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
            if at > 0 {
                let gap = cut_end(app, "   ", room);
                room = room.saturating_sub(columns(app, &gap));
                view.add(&shown(gap, None));
            }
            let part = cut_end(app, part, room);
            room = room.saturating_sub(columns(app, &part));
            let text = shown(part, *color);
            if marked == Some(at) {
                text.fg(self.theme.highlight_fg).bg(self.theme.highlight_bg).bold();
            }
            view.add(&text);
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

/// The word for how the link from here to `member` stands: none where it is switched off or cannot be dialed, down as
/// `disconnected` says, or else connected, in `theme`'s color for it.
fn stands(theme: Theme, member: &Member, disconnected: Option<&Disconnected>) -> Part {
    match disconnected {
        _ if member.off => ("switched off".to_owned(), Some(theme.muted)),
        _ if !member.can_be_dialed() => ("cannot be dialed".to_owned(), Some(theme.muted)),
        Some(disconnected) => {
            let word = if disconnected.retrying { "reconnecting" } else { "disconnected" };
            (word.to_owned(), Some(theme.warning))
        }
        None => ("connected".to_owned(), Some(theme.success)),
    }
}

/// `addresses`, written one after another, or `none` where there are none.
fn addresses_or(addresses: &[SocketAddr], none: &str) -> String {
    match addresses {
        [] => none.to_owned(),
        addresses => addresses.iter().map(SocketAddr::to_string).collect::<Vec<_>>().join(", "),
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
        ReachableBy::Nobody => {
            "No other machine: the daemon listens nowhere, and the links other members hold to it end."
        }
        ReachableBy::Code => "A machine that pairs with a code made here, and the other members of its group.",
        ReachableBy::Tailscale => "As by code, and also your devices on Tailscale, which pair with no code.",
    }
}

/// What a row of the grid of agent links calls `machine`: a member by its name, or this machine.
fn named(machine: &Option<String>) -> &str {
    machine.as_deref().unwrap_or(THIS_MACHINE)
}

/// Whether `switch` of `member` is on, as the daemon told it.
fn is_on(member: &Member, switch: Switch) -> bool {
    match switch {
        Switch::On => !member.off,
        Switch::Remove => true,
    }
}

/// Whether the group dials `member` at `ip`.
fn member_at(member: &Member, ip: IpAddr) -> bool {
    member.addresses.iter().any(|address| address.ip() == ip)
}

/// `text` followed by spaces to fill `width` of `app`'s columns.
fn pad(app: &App, text: &str, width: usize) -> String {
    format!("{text}{}", " ".repeat(width.saturating_sub(columns(app, text))))
}

#[cfg(test)]
mod tests {
    use crate::link::{Answered, Disconnected};
    use crate::screen::Start;
    use crate::testing::{machines_asked, settled, starting};
    use lithium_protocol::DaemonMessage;
    use lithium_protocol::machines::{
        AgentLink, AgentLinksOf, Held, MachinesAnswer, MachinesRequest, Member, NotKnown, ReachableBy,
    };
    use opentui::testing::TestApp;

    /// The line of `frame` that holds `text`.
    fn line<'a>(frame: &'a str, text: &str) -> &'a str {
        frame.lines().find(|line| line.contains(text)).unwrap_or_else(|| panic!("no {text:?} in\n{frame}"))
    }

    /// The words after `name` in its row of the grid of agent links in `frame`.
    fn grid_row(frame: &str, name: &str) -> String {
        let grid = frame.split("Agent links").nth(1).unwrap_or_else(|| panic!("no grid in\n{frame}"));
        // Past the heading's own line and the one naming each column.
        let shown = grid.lines().skip(2).find(|shown| shown.trim_start_matches([' ', '›']).starts_with(name)).unwrap();
        shown.split_once(name).unwrap().1.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// A member named `name`, dialed at an address, switched on, with its agent link off.
    fn member(name: &str) -> Member {
        let addresses = vec!["192.0.2.7:7300".parse().unwrap()];
        Member {
            name: name.to_owned(),
            addresses,
            listens_nowhere: false,
            off: false,
            agent_link: false,
            connected: false,
            last_connected: None,
        }
    }

    /// The daemon's message listing `members`.
    fn listed(members: Vec<Member>) -> DaemonMessage {
        DaemonMessage::Machines { members, dialed_at: Vec::new(), codes: Vec::new() }
    }

    /// The request for the agent links of the member `name`.
    fn read(name: &str) -> MachinesRequest {
        MachinesRequest::AgentLinks { machine: Some(name.to_owned()) }
    }

    /// The answer that the member `name` holds `links`, each to a member by its name or this machine where `None`.
    fn links_of(name: &str, links: &[(Option<&str>, bool)]) -> MachinesAnswer {
        let links = links.iter().map(|(to, on)| AgentLink { to: to.map(str::to_owned), on: *on }).collect();
        MachinesAnswer::AgentLinks(AgentLinksOf { machine: Some(name.to_owned()), held: Held::Known { links } })
    }

    /// What the page has asked this machine's daemon, so that each request is answered by what it asks for, whatever
    /// order the page asks in.
    struct Asked(Vec<(u64, MachinesRequest)>);

    impl Asked {
        /// Letting go of what was asked before.
        fn new() -> Self {
            machines_asked();
            Self(Vec::new())
        }

        /// Answers the latest request the page asked that is `asked` with `answer`.
        fn answer(&mut self, app: &TestApp, asked: &MachinesRequest, answer: MachinesAnswer) {
            self.0.extend(machines_asked());
            let found = self.0.iter().rev().find(|(_, each)| each == asked);
            let (request, _) = found.unwrap_or_else(|| panic!("the page never asked {asked:?}"));
            app.proxy().send(Answered { request: *request, answer: Ok(answer) }).unwrap();
        }
    }

    /// Each switch the page shows is as its machine holds it, and changes as that machine's word does, with no key
    /// pressed: a member's view and this machine's row of agent links as this machine's daemon tells them, and another
    /// member's row of agent links as that member answered, while a row whose member did not answer shows no switch.
    #[test]
    fn each_switch_shows_as_its_machine_holds_it_and_a_row_not_heard_from_shows_none() {
        let (app, _) = starting(100, 40, Start::Projects { agent: None });
        let mut asked = Asked::new();
        app.press("c");
        asked.answer(&app, &MachinesRequest::Refresh, MachinesAnswer::Tailnet { devices: Vec::new() });
        let mut members = vec![member("framework"), Member { off: true, ..member("mac-mini") }];
        app.proxy().send(listed(members.clone())).unwrap();
        settled(&app);
        asked.answer(&app, &read("framework"), links_of("framework", &[(None, true), (Some("mac-mini"), false)]));
        let not_known =
            AgentLinksOf { machine: Some("mac-mini".to_owned()), held: Held::NotKnown { why: NotKnown::SwitchedOff } };
        asked.answer(&app, &read("mac-mini"), MachinesAnswer::AgentLinks(not_known));
        settled(&app);
        for _ in 0..2 {
            app.press("down");
        }
        app.press("enter");
        let opened = settled(&app);
        app.press("escape");
        let before = settled(&app);
        members[1] = Member { off: false, agent_link: true, ..member("mac-mini") };
        app.proxy().send(listed(members)).unwrap();
        let after = settled(&app);
        app.press("enter");
        let changed = settled(&app);

        let switched_on = |frame: &str| {
            line(frame, "Switched on")
                .split("Switched on")
                .nth(1)
                .map(str::trim)
                .map(|rest| rest.split_whitespace().next().unwrap_or_default().to_owned())
        };
        assert_eq!(switched_on(&opened).as_deref(), Some("No"), "{opened}");
        assert_eq!(switched_on(&changed).as_deref(), Some("Yes"), "{changed}");
        assert_eq!(
            (grid_row(&before, "This machine"), grid_row(&after, "This machine")),
            ("No No".to_owned(), "No Yes".to_owned()),
            "{after}"
        );
        assert_eq!(grid_row(&after, "framework"), "Yes No", "{after}");
        assert_eq!(grid_row(&after, "mac-mini"), "not known: switched off here", "{after}");
    }

    /// A member's row shows what turning one of its links confirmed, whichever answer comes first, rather than the link
    /// as it stood before beside the word that it was turned: a read asked before the turn and answered after it is let
    /// go, and r pressed while the turn is out asks nothing more of the row.
    #[test]
    fn a_row_shows_what_turning_its_link_confirmed_whichever_answer_comes_first() {
        let (app, _) = starting(100, 40, Start::Projects { agent: None });
        let mut asked = Asked::new();
        app.press("c");
        app.proxy().send(listed(vec![member("studio")])).unwrap();
        settled(&app);
        asked.answer(&app, &read("studio"), links_of("studio", &[(None, false)]));
        settled(&app);
        app.press("r");
        // To studio's row of agent links, its one switch that to this machine.
        for _ in 0..3 {
            app.press("down");
        }
        app.press("enter");
        let turned = MachinesRequest::SetAgentLink { from: Some("studio".to_owned()), to: None, on: true };
        asked.answer(&app, &turned, links_of("studio", &[(None, true)]));
        settled(&app);
        asked.answer(&app, &read("studio"), links_of("studio", &[(None, false)]));
        let frame = settled(&app);

        // And the other way about: r pressed while a turn is out, the turn answered, then any read answered with the
        // link as it stood before the turn.
        app.press("enter");
        app.press("ctrl+y");
        app.press("r");
        let turned = MachinesRequest::SetAgentLink { from: Some("studio".to_owned()), to: None, on: false };
        asked.answer(&app, &turned, links_of("studio", &[(None, false)]));
        settled(&app);
        asked.answer(&app, &read("studio"), links_of("studio", &[(None, true)]));
        let again = settled(&app);

        assert_eq!(grid_row(&frame, "studio"), "Yes", "{frame}");
        assert!(frame.contains("Agents on studio may work on this machine now."), "{frame}");
        assert_eq!(grid_row(&again, "studio"), "No", "{again}");
        assert!(again.contains("Agents on studio may no longer start work on this machine"), "{again}");
    }

    /// The row says how this machine can be reached only while the daemon that said it is there: once it is lost the
    /// row says it is not known, and Enter opens no choice, until a daemon says it again.
    #[test]
    fn how_this_machine_can_be_reached_shows_only_while_its_daemon_is_there() {
        let (app, _) = starting(100, 24, Start::Projects { agent: None });
        app.press("c");
        app.proxy().send(listed(vec![member("hs420")])).unwrap();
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
