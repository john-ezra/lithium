//! What the page shows is what this machine's daemon last told, never what the page asked. A machine held as
//! `Option<String>` is a member by the daemon's name for it, or this machine where `None`. Remove from the group
//! removes the machine for every member, where T3 Code's "Remove from this device" removes it for one device alone,
//! since here every member holds the one group. Agent links are drawn as a sequence diagram, each arrow on a line of
//! its own between two lifelines, so the drawing needs no routing and never crosses itself, whatever the number of
//! machines.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Context, Feature};
use crate::fit::{columns, cut_end, one_line, printable_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::machines::{
    self, ADDRESS_FAULT, CANNOT_BE_DIALED, NOT_ASKED, THIS_MACHINE, answered, clock, is_pairing_link, lasting,
    not_known, pairing_link, read_pairing_link,
};
use crate::window::Window;
use lithium_client::daemons::{Daemons, MachinesListed, Reachability, Ticket};
use lithium_client::data::{
    AgentLink, AgentLinksState, MachineKind, Member, PairingCode, ReachableBy, TailnetDevice, UnusedCode,
};
use lithium_client::link::Disconnected;
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::response::machines::MachinesResponse;
use lithium_client::revision::Revision;
use opentui::input::{KeyCode, KeyEvent, KeyEventKind, Modifiers};
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::ops::Range;

#[derive(Debug, PartialEq, Eq)]
pub enum MachinesPageChoice {
    Back,
    /// Sent by the page through its context, each answer awaited under the ticket it is sent with.
    Ask(Vec<Asked>),
}

/// What the page asks of the group, by which it reads the answer. A machine held as `Option<String>` is as above.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
    Refresh,
    AgentLinks(String),
    Allow(String),
    Pair { name: String, address: SocketAddr, code: PairingCode },
    PairTailnet(String),
    Forget(String),
    Switch { name: String, on: bool },
    SetReachability(ReachableBy),
    SetKind { machine: Option<String>, kind: MachineKind },
    SetAgentLink { from: Option<String>, to: Option<String>, on: bool },
    Revoke(u64),
}

impl Asked {
    fn send(self, daemons: &Daemons) -> Ticket {
        match self {
            Asked::Refresh => daemons.refresh_machines(),
            Asked::AgentLinks(name) => daemons.read_agent_links(Some(name)),
            Asked::Allow(name) => daemons.make_pairing_code(name),
            Asked::Pair { name, address, code } => daemons.pair_machine(name, address, code),
            Asked::PairTailnet(device) => daemons.pair_tailnet_device(device, None, None),
            Asked::Forget(name) => daemons.forget_machine(name),
            Asked::Switch { name, on } => daemons.switch_machine(name, on),
            Asked::SetReachability(by) => daemons.set_reachability(by),
            Asked::SetKind { machine, kind } => daemons.set_kind(machine, kind),
            Asked::SetAgentLink { from, to, on } => daemons.set_agent_link(from, to, on),
            Asked::Revoke(code) => daemons.revoke_pairing_code(code),
        }
    }

    /// What is said once the daemon answers that it is done.
    fn done(&self) -> Option<String> {
        match self {
            Asked::Pair { name, address, .. } => Some(machines::paired(name, *address)),
            Asked::Forget(name) => Some(machines::forgot(name)),
            Asked::Revoke(code) => Some(machines::revoked(*code)),
            _ => None,
        }
    }
}

/// By what it shows, so the cursor stays on it however the lists change around it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Kind,
    Reachable,
    Code(u64),
    /// The daemon's name for it, which no other member has there and which never changes.
    Member(String),
    Machines,
    /// From the machine whose agents start work to the one they may work on.
    Arrow(Option<String>, Option<String>),
    /// By its first tailnet address, which is its own where its name need not be.
    Device(IpAddr),
}

#[derive(Clone, PartialEq)]
enum Mark {
    Row(Row),
    Box(Option<String>),
    Switch(Switch),
    Choice(Choosing),
}

/// What is chosen among, with the choice the cursor is on. A kind is this machine's, or a member's by its name.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Choosing {
    Reach(ReachableBy),
    Kind(Option<String>, MachineKind),
}

impl Choosing {
    fn among(&self) -> Vec<Self> {
        match self {
            Choosing::Reach(_) => REACHES.into_iter().map(Choosing::Reach).collect(),
            Choosing::Kind(machine, _) => KINDS.into_iter().map(|kind| Choosing::Kind(machine.clone(), kind)).collect(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Switch {
    On,
    Kind,
    Remove,
}

const SWITCHES: [Switch; 3] = [Switch::On, Switch::Kind, Switch::Remove];

const BOX_NAME: usize = 16;

const BOX_GAP: usize = 3;

const REACHES: [ReachableBy; 2] = [ReachableBy::Code, ReachableBy::Tailscale];

const KINDS: [MachineKind; 3] = [MachineKind::Both, MachineKind::Controller, MachineKind::Worker];

/// The longest label under This machine.
const LABEL: usize = "Listens for other machines at".len();

#[derive(Clone, Debug)]
enum MachinesPrompt {
    Address,
    Code(SocketAddr),
    Name(SocketAddr, PairingCode),
    Allowed,
    TurnOff(Switch, Asked),
    StopAgents(Option<String>, Option<String>),
    /// Of this machine, or of a member by its name.
    Controller(Option<String>),
    Revoke(u64, String),
}

impl MachinesPrompt {
    /// Whether it is a question to confirm, where the others take what is typed.
    fn confirms(&self) -> bool {
        matches!(self, Self::TurnOff(..) | Self::StopAgents(..) | Self::Controller(_) | Self::Revoke(..))
    }
}

/// The daemon keeps what the code is for and when it runs out; the page alone holds what it reads.
struct Code {
    id: u64,
    code: PairingCode,
}

enum Unshown {
    /// For the first time since the page opened.
    Asking,
    /// Follows "not known: ".
    NotKnown(String),
}

#[derive(Default)]
struct AgentLinksLookup {
    /// The one request yet to be answered, whose answer alone they take. A set takes the place of a read, and no read
    /// is made while a set is out, so no answer from before a set ever stands over the set's, whichever comes first.
    out: Option<OutstandingRequest>,
    /// `None` until the daemon answers after the page opened or the member came to be listed.
    held: Option<Result<AgentLinksState, String>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OutstandingRequest {
    Read(Ticket),
    Set(Ticket),
}

impl OutstandingRequest {
    fn ticket(self) -> Ticket {
        match self {
            OutstandingRequest::Read(ticket) | OutstandingRequest::Set(ticket) => ticket,
        }
    }
}

struct Tailnet {
    devices: Vec<TailnetDevice>,
}

pub struct MachinesPage {
    pub view: View,
    title: Text,
    rows: View,
    notice: Text,
    prompt: Text,
    keys: Text,
    pub named: KeysLine,
    members: Option<Vec<Member>>,
    dialed_at: Vec<SocketAddr>,
    codes: Vec<UnusedCode>,
    /// What the daemon keeps in memory alone, its codes and the links that stand, is then not known.
    lost: bool,
    /// Seconds since the Unix epoch, as of the last draw.
    now: u64,
    /// All from the one message that carries them, so what is shown of this machine never disagrees.
    reachable: Option<Reachability>,
    tailnet: Option<Result<Tailnet, String>>,
    /// Waits apart from `waiting`, as Tailscale may be slow to answer and nothing else on the page waits on it.
    listing: Option<Ticket>,
    /// `None` while the page is closed or since the daemon was lost. Each member's read waits apart from `waiting` and
    /// from every other, since a member may be slow to answer. This machine's own links come from `members` instead.
    heard: Option<HashMap<String, AgentLinksLookup>>,
    cursor: Option<Row>,
    window: Window<Mark>,
    at_box: Option<String>,
    linking: Option<(Option<String>, Option<String>)>,
    opened: Option<(String, Switch)>,
    choosing: Option<Choosing>,
    refused: Option<(Choosing, String)>,
    asking: Option<(MachinesPrompt, String)>,
    code: Option<Code>,
    /// One request goes at a time.
    waiting: Option<(Ticket, Asked)>,
    listed_since_asked: bool,
    reached_since_asked: bool,
    /// Until the daemon tells the lists, the page shows them from before and asks nothing more, so that a key pressed
    /// again is not taken for a second request.
    settling: bool,
    said: Option<(String, bool)>,
    room: Room,
    /// The library's tellings of the group and of the reachability, as the page last took them.
    told: (Revision, Revision),
}

const MOVE_KEYS: &[Hint] = &[Hint::own("esc", "back"), Hint::own("↑↓", "move"), Hint::own("ctrl+c", "quit")];

const PAGE_KEYS: &[Hint] = &[Hint::own("p", "pair by code"), Hint::own("a", "make a code"), Hint::own("r", "refresh")];

impl MachinesPage {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "Machines").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let notice = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let prompt = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let body = View::new(app).column().child(&rows).child(&notice).child(&prompt);
        let view = dialog::content(app, &title, None, &body, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self {
            view,
            title,
            rows,
            notice,
            prompt,
            keys,
            named,
            window,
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
            at_box: None,
            linking: None,
            opened: None,
            choosing: None,
            refused: None,
            asking: None,
            code: None,
            waiting: None,
            listed_since_asked: false,
            reached_since_asked: false,
            settling: false,
            said: None,
            room: room.clone(),
            told: Default::default(),
        }
    }

    pub fn open(&mut self) -> Option<MachinesPageChoice> {
        (self.asking, self.code, self.said, self.tailnet, self.opened) = (None, None, None, None, None);
        (self.choosing, self.refused, self.heard, self.at_box, self.linking) = (None, None, None, None, None);
        self.cursor = self.rows_in_order().into_iter().next();
        self.view.visible(true);
        self.refresh()
    }

    /// A question about a member goes once anything of it the view switches changes, so what is confirmed is always
    /// asked of the member as it shows. Every member is asked for its agent links again when one comes, goes, or
    /// becomes askable or stops being so, or changes its kind, since a member may hold a link to the one that came, a
    /// name that went may come to name another machine, links not known may now be known, and a link a kind decided
    /// may be a switch again.
    pub fn listed(
        &mut self,
        members: Vec<Member>,
        dialed_at: Vec<SocketAddr>,
        codes: Vec<UnusedCode>,
        cx: &mut dyn Context,
    ) {
        self.code.take_if(|made| !codes.iter().any(|code| code.id == made.id));
        if let Some(Row::Device(ip)) = self.cursor
            && let Some(member) = members.iter().find(|member| member_at(member, ip))
        {
            self.cursor = Some(Row::Member(member.name.clone()));
        }
        let listed = |name: &str| members.iter().find(|member| member.name == name);
        if let (Some((MachinesPrompt::TurnOff(..), _)), Some((name, _))) = (&self.asking, &self.opened) {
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
        self.choosing.take_if(|choosing| matches!(choosing, Choosing::Kind(Some(name), _) if listed(name).is_none()));
        let askable = |members: &[Member]| {
            members
                .iter()
                .map(|member| (member.name.clone(), !member.off && member.can_be_dialed(), member.kind))
                .collect::<Vec<_>>()
        };
        let changed = self.members.as_deref().map(askable) != Some(askable(&members));
        self.keeping_cursor(|page| {
            (page.members, page.dialed_at, page.codes, page.lost) = (Some(members), dialed_at, codes, false);
        });
        self.still_asked();
        (self.listed_since_asked, self.settling) = (true, false);
        if changed {
            let asks = self.ask_agent_links();
            self.send_asks(asks, cx);
        }
    }

    fn send_asks(&mut self, asks: Vec<Asked>, cx: &mut dyn Context) {
        for asked in asks {
            let ticket = asked.clone().send(cx.daemons());
            cx.hear(ticket);
            self.sent(asked, ticket);
        }
    }

    /// So that what is asked for is always the link as it shows.
    fn still_asked(&mut self) {
        let said = "That agent link changed meanwhile, so nothing was done: ask again of what shows now.";
        if let Some((MachinesPrompt::StopAgents(from, to), _)) = &self.asking
            && self.cell(from, to) != Some(true)
        {
            (self.asking, self.said) = (None, Some((said.to_owned(), true)));
        }
        if let Some((from, to)) = &self.linking
            && self.cell(from, to) != Some(false)
        {
            (self.linking, self.said) = (None, Some((said.to_owned(), true)));
        }
    }

    /// Every member is asked for its agent links again when this machine's kind changes, since which links into this
    /// machine are switches follows from it.
    pub fn reached(&mut self, reachable: Reachability, cx: &mut dyn Context) {
        let changed = self.reachable.as_ref().is_some_and(|before| before.kind != reachable.kind);
        self.reachable = Some(reachable);
        (self.reached_since_asked, self.settling) = (true, false);
        if changed {
            let asks = self.ask_agent_links();
            self.send_asks(asks, cx);
        }
    }

    pub fn daemon_lost(&mut self) {
        (self.reachable, self.choosing, self.refused, self.linking) = (None, None, None, None);
        self.keeping_cursor(|page| (page.lost, page.heard) = (true, None));
        self.asking.take_if(|(asking, _)| asking.confirms());
        if self.waiting.take().is_some() || self.settling {
            self.said = Some(("The daemon was lost before it answered: ask again once it is back.".to_owned(), true));
        }
        self.settling = false;
    }

    /// For an arrow, the place stays within the agent links while they show, so turning off the last link leaves the
    /// cursor on the boxes and not on a device, which enter would add.
    fn keeping_cursor(&mut self, change: impl FnOnce(&mut Self)) {
        let at = self.cursor.as_ref().and_then(|cursor| self.rows_in_order().iter().position(|row| row == cursor));
        let arrow = matches!(self.cursor, Some(Row::Arrow(..)));
        change(self);
        let rows = self.rows_in_order();
        if !self.cursor.as_ref().is_some_and(|cursor| rows.contains(cursor)) {
            let drawing = rows.iter().rposition(|row| matches!(row, Row::Machines | Row::Arrow(..)));
            let last = drawing.filter(|_| arrow).unwrap_or(rows.len().saturating_sub(1));
            self.cursor = at.and_then(|at| rows.get(at.min(last))).or(rows.first()).cloned();
        }
    }

    fn refresh(&mut self) -> Option<MachinesPageChoice> {
        let mut asks = Vec::new();
        if self.listing.is_none() {
            asks.push(Asked::Refresh);
        }
        self.heard.get_or_insert_default();
        asks.extend(self.ask_agent_links());
        (!asks.is_empty()).then_some(MachinesPageChoice::Ask(asks))
    }

    fn ask_agent_links(&mut self) -> Vec<Asked> {
        let Some(heard) = &mut self.heard else { return Vec::new() };
        let reached = self.members.iter().flatten().filter(|member| member.can_be_dialed());
        let names: Vec<String> = reached.map(|member| member.name.clone()).collect();
        heard.retain(|name, _| names.contains(name));
        let mut asks = Vec::new();
        for name in names {
            let row = heard.entry(name.clone()).or_default();
            if !matches!(row.out, Some(OutstandingRequest::Set(_))) {
                asks.push(Asked::AgentLinks(name));
            }
        }
        asks
    }

    /// Where its answer is awaited follows from what it asks.
    fn sent(&mut self, asked: Asked, ticket: Ticket) {
        match asked {
            Asked::Refresh => self.listing = Some(ticket),
            Asked::AgentLinks(name) => {
                if let Some(row) = self.heard_of(&name) {
                    row.out = Some(OutstandingRequest::Read(ticket));
                }
            }
            asked => {
                if let Asked::SetAgentLink { from: Some(name), .. } = &asked
                    && let Some(row) = self.heard_of(name)
                {
                    row.out = Some(OutstandingRequest::Set(ticket));
                }
                self.waiting = Some((ticket, asked));
            }
        }
    }

    fn heard_of(&mut self, name: &str) -> Option<&mut AgentLinksLookup> {
        self.heard.as_mut()?.get_mut(name)
    }

    pub fn answered(&mut self, app: &App, ticket: Ticket, response: Response) {
        let answer = answered(response);
        if self.listing.take_if(|waits_on| *waits_on == ticket).is_some() {
            let listed = match answer {
                Ok(MachinesResponse::Tailnet(devices)) => Ok(Tailnet { devices }),
                Err(reason) => Err(reason),
                Ok(_) => Err(NOT_ASKED.to_owned()),
            };
            self.keeping_cursor(|page| page.tailnet = Some(listed));
            return;
        }
        let read = self.heard.iter().flatten().find(|(_, row)| row.out == Some(OutstandingRequest::Read(ticket)));
        if let Some(name) = read.map(|(name, _)| name.clone()) {
            let held = match answer {
                Ok(MachinesResponse::AgentLinks(row)) if row.machine.as_ref() == Some(&name) => Ok(row.held),
                Err(reason) => Err(shown_reason(app, &reason)),
                Ok(_) => Err(NOT_ASKED.to_owned()),
            };
            self.answered_links(ticket, name, Some(held));
            return;
        }
        let Some((_, asked)) = self.waiting.take_if(|(waits_on, _)| *waits_on == ticket) else { return };
        if let Asked::SetReachability(by) = asked {
            let refused = match answer {
                Ok(MachinesResponse::Reachability { .. }) => {
                    self.settling = !self.reached_since_asked;
                    None
                }
                Err(reason) => Some(shown_reason(app, &reason)),
                Ok(_) => Some(NOT_ASKED.to_owned()),
            };
            match (refused, &self.choosing) {
                (Some(reason), Some(_)) => self.refused = Some((Choosing::Reach(by), reason)),
                (Some(reason), None) => {
                    self.said = Some((format!("Cannot change how this machine can be reached: {reason}"), true));
                }
                (None, _) => {}
            }
            return;
        }
        if let Asked::SetKind { machine, kind } = asked {
            let set = match answer {
                Ok(MachinesResponse::Kind { machine: of, kind: now }) if of == machine => {
                    machines::kind_set(machine.as_deref(), kind, now)
                }
                Err(reason) => Err(shown_reason(app, &reason)),
                Ok(_) => Err(NOT_ASKED.to_owned()),
            };
            match (set, &self.choosing) {
                (Ok(said), _) => {
                    // This machine's shows as the daemon tells of itself, and a member's as it tells of the group.
                    self.settling = match machine {
                        None => !self.reached_since_asked,
                        Some(_) => !self.listed_since_asked,
                    };
                    self.said = Some((said, false));
                }
                (Err(reason), Some(_)) => self.refused = Some((Choosing::Kind(machine, kind), reason)),
                (Err(reason), None) => self.said = Some((format!("Cannot set the kind: {reason}"), true)),
            }
            return;
        }
        let failed = |doing: &str, reason: &str| (format!("Cannot {doing}: {}", shown_reason(app, reason)), true);
        let doing = match &asked {
            Asked::Allow(_) => "make a code",
            Asked::Pair { .. } | Asked::PairTailnet(_) => "add it to the group",
            Asked::Switch { on: true, .. } => "switch it on",
            Asked::Switch { on: false, .. } => "switch it off",
            Asked::SetAgentLink { on: true, .. } => "turn the agent link on",
            Asked::SetAgentLink { on: false, .. } => "turn the agent link off",
            Asked::Revoke(_) => "revoke the code",
            _ => "remove it from the group",
        };
        if let Asked::SetAgentLink { from: Some(name), .. } = &asked {
            let held = match &answer {
                Ok(MachinesResponse::AgentLinks(row)) if row.machine.as_ref() == Some(name) => {
                    Some(Ok(row.held.clone()))
                }
                _ => None,
            };
            self.answered_links(ticket, name.clone(), held);
        }
        let changed = !matches!(asked, Asked::Allow(_));
        self.said = match (asked, answer) {
            (_, Err(reason)) => Some(failed(doing, &reason)),
            (Asked::Allow(_), Ok(MachinesResponse::Code { id, code, .. })) => {
                self.code = Some(Code { id, code });
                None
            }
            (Asked::Switch { name, on }, Ok(MachinesResponse::Switched { told, not_told })) => {
                self.settling = !self.listed_since_asked;
                Some((machines::switched(&name, on, told, not_told), false))
            }
            (Asked::SetAgentLink { from, to, on }, Ok(MachinesResponse::AgentLinks(row))) if row.machine == from => {
                let said = machines::agent_link_set(&row, to.as_deref(), on);
                // This machine's links show as the daemon tells its members, which it has yet to do; a member's took
                // the answer above.
                if row.machine.is_none() {
                    self.settling = !self.listed_since_asked;
                }
                Some(match said {
                    Ok(said) => (said, false),
                    Err(why) => failed(doing, &why),
                })
            }
            (asked, Ok(MachinesResponse::Done)) => {
                self.settling = changed && !self.listed_since_asked;
                asked.done().map(|said| (said, false))
            }
            (Asked::PairTailnet(_), Ok(MachinesResponse::Paired { name, address })) => {
                self.settling = !self.listed_since_asked;
                Some((machines::paired(&name, address), false))
            }
            _ => Some(failed(doing, NOT_ASKED)),
        };
    }

    /// `now` is seconds since the Unix epoch.
    fn at(&mut self, now: u64) {
        self.keeping_cursor(|page| page.now = now);
        let good = |id: u64| self.unused().any(|code| code.id == id);
        let (shown, asked) = (
            self.code.as_ref().is_some_and(|made| self.codes.iter().any(|code| code.id == made.id) && !good(made.id)),
            matches!(&self.asking, Some((MachinesPrompt::Revoke(id, _), _)) if !good(*id)),
        );
        if shown {
            self.code = None;
        }
        if asked {
            self.asking = None;
        }
    }

    fn unused(&self) -> impl Iterator<Item = &UnusedCode> {
        self.codes.iter().filter(|code| !self.lost && code.expires > self.now)
    }

    fn busy(&self) -> bool {
        self.waiting.is_some() || self.settling
    }

    /// A key held down, where the terminal says so, is pressed once, but for the arrows.
    pub fn key(&mut self, key: &KeyEvent) -> Option<MachinesPageChoice> {
        if key.kind == KeyEventKind::Release {
            return None;
        }
        if key.kind != KeyEventKind::Repeat {
            self.said = None;
        }
        if self.asking.is_some() {
            return self.typed(key);
        }
        if self.choosing.is_some() {
            return self.choice_key(key);
        }
        if self.opened.is_some() {
            return self.view_key(key);
        }
        if self.linking.is_some() {
            return self.link_key(key);
        }
        let rows = self.rows_in_order();
        let at = self.cursor.as_ref().and_then(|cursor| rows.iter().position(|row| row == cursor)).unwrap_or(0);
        match () {
            () if key.matches("escape") => {
                // Left, the page asks no member that comes to be listed until it opens again.
                self.heard = None;
                return Some(MachinesPageChoice::Back);
            }
            () if key.matches("up") => self.cursor = rows.get(at.saturating_sub(1)).cloned(),
            () if key.matches("down") => self.cursor = rows.get((at + 1).min(rows.len().saturating_sub(1))).cloned(),
            () if key.matches("left") || key.matches("right") => {
                if self.cursor == Some(Row::Machines)
                    && let Some(to) = beside(&self.machines(), &self.boxed(), key.matches("left"))
                {
                    self.at_box = to;
                }
            }
            () if key.kind == KeyEventKind::Repeat => {}
            () if key.matches("r") => return self.refresh(),
            () if self.busy() => {}
            () if key.matches("p") => self.asking = Some((MachinesPrompt::Address, String::new())),
            () if key.matches("a") => self.asking = Some((MachinesPrompt::Allowed, String::new())),
            () if key.matches("b") => {
                if let Some(Row::Arrow(from, to)) = self.cursor.clone()
                    && self.unlinked(&to).contains(&from)
                {
                    return Some(self.ask(Asked::SetAgentLink { from: to, to: from, on: true }));
                }
            }
            () if key.matches("enter") => match self.cursor.clone() {
                Some(Row::Kind) if let Some(reachable) = &self.reachable => {
                    (self.choosing, self.refused) = (Some(Choosing::Kind(None, reachable.kind)), None);
                }
                Some(Row::Reachable) => match &self.reachable {
                    Some(Reachability { kind: MachineKind::Controller, .. }) => {
                        let said = "A controller listens nowhere, so no machine reaches it: Kind, above, changes that.";
                        self.said = Some((said.to_owned(), false));
                    }
                    Some(reachable) => {
                        let on = reachable.by.unwrap_or(ReachableBy::Tailscale);
                        (self.choosing, self.refused) = (Some(Choosing::Reach(on)), None);
                    }
                    None => {}
                },
                Some(Row::Code(id)) => {
                    let name = self.unused().find(|code| code.id == id).map(|code| code.name.clone());
                    self.asking = name.map(|name| (MachinesPrompt::Revoke(id, name), String::new()));
                }
                Some(Row::Member(name)) if self.member(&name).is_some() => self.opened = Some((name, Switch::On)),
                Some(Row::Machines) => self.link_from(self.boxed()),
                Some(Row::Arrow(from, to)) if self.decided(&from, &to).is_some() => {
                    let to = to.as_deref().map_or_else(|| THIS_MACHINE.to_owned(), printable_line);
                    let said = format!(
                        "{to} is a worker, so this link is always on: the agents of every other machine of its group \
                         may work there."
                    );
                    self.said = Some((said, false));
                }
                Some(Row::Arrow(from, to)) if self.cell(&from, &to) == Some(true) => {
                    self.asking = Some((MachinesPrompt::StopAgents(from, to), String::new()));
                }
                Some(Row::Device(address)) => {
                    let device = address.to_string();
                    return Some(self.ask(Asked::PairTailnet(device)));
                }
                _ => {}
            },
            () => {}
        }
        None
    }

    fn marked(&self) -> Option<Mark> {
        match (&self.opened, &self.choosing, &self.cursor) {
            (_, Some(on), _) => Some(Mark::Choice(on.clone())),
            (Some((_, switch)), None, _) => Some(Mark::Switch(*switch)),
            (None, None, Some(Row::Machines)) => Some(Mark::Box(self.boxed())),
            (None, None, cursor) => cursor.clone().map(Mark::Row),
        }
    }

    fn view_key(&mut self, key: &KeyEvent) -> Option<MachinesPageChoice> {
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
                let asking = if key.matches("p") { MachinesPrompt::Address } else { MachinesPrompt::Allowed };
                self.asking = Some((asking, String::new()));
            }
            () if key.matches("enter") => return self.turn(on),
            () => {}
        }
        None
    }

    fn choice_key(&mut self, key: &KeyEvent) -> Option<MachinesPageChoice> {
        let on = self.choosing.clone()?;
        let among = on.among();
        let at = among.iter().position(|each| *each == on).unwrap_or(0);
        match () {
            () if key.matches("escape") => (self.choosing, self.refused) = (None, None),
            () if key.matches("up") => self.choosing = among.get(at.saturating_sub(1)).cloned(),
            () if key.matches("down") => self.choosing = among.get((at + 1).min(among.len() - 1)).cloned(),
            () if key.kind == KeyEventKind::Repeat || self.busy() => {}
            () if key.matches("enter") => return self.choose(on),
            () => {}
        }
        None
    }

    /// What is in force of what `choosing` chooses among; `None` where nothing is, or it is not known.
    fn chosen_now(&self, choosing: &Choosing) -> Option<Choosing> {
        match choosing {
            Choosing::Reach(_) => self.reachable.as_ref()?.by.map(Choosing::Reach),
            Choosing::Kind(None, _) => Some(Choosing::Kind(None, self.reachable.as_ref()?.kind)),
            Choosing::Kind(Some(name), _) => Some(Choosing::Kind(Some(name.clone()), self.member(name)?.kind)),
        }
    }

    /// Making a machine a controller is confirmed where it ends a link: of a member always, and of this machine where
    /// its group has another.
    fn choose(&mut self, on: Choosing) -> Option<MachinesPageChoice> {
        self.reachable.as_ref()?;
        if self.chosen_now(&on).as_ref() == Some(&on) {
            return None;
        }
        match on {
            Choosing::Reach(by) => Some(self.ask(Asked::SetReachability(by))),
            Choosing::Kind(machine, MachineKind::Controller)
                if machine.is_some() || self.members.as_ref().is_some_and(|members| !members.is_empty()) =>
            {
                self.asking = Some((MachinesPrompt::Controller(machine), String::new()));
                None
            }
            Choosing::Kind(machine, kind) => Some(self.ask(Asked::SetKind { machine, kind })),
        }
    }

    fn turn(&mut self, switch: Switch) -> Option<MachinesPageChoice> {
        let member = self.shown_member()?;
        let name = member.name.clone();
        let request = match switch {
            Switch::On => Asked::Switch { name, on: member.off },
            Switch::Kind => {
                match member.can_be_dialed() {
                    true => (self.choosing, self.refused) = (Some(Choosing::Kind(Some(name), member.kind)), None),
                    false => self.said = Some((kind_set_there(&name), false)),
                }
                return None;
            }
            Switch::Remove => Asked::Forget(name),
        };
        if is_on(member, switch) {
            self.asking = Some((MachinesPrompt::TurnOff(switch, request), String::new()));
            return None;
        }
        Some(self.ask(request))
    }

    fn link_from(&mut self, from: Option<String>) {
        let name = from.as_deref().map_or_else(|| THIS_MACHINE.to_owned(), printable_line);
        let said = match self.agent_links(&from) {
            Err(Unshown::Asking) => format!("{name}'s links are not known yet: it is being asked for them."),
            Err(Unshown::NotKnown(why)) => format!("{name}'s links are not known: {}.", why.trim_end_matches('.')),
            Ok(_) => match self.unlinked(&from).into_iter().next() {
                Some(to) => {
                    self.linking = Some((from, to));
                    return;
                }
                None if self.kind_of(&from) == Some(MachineKind::Worker) => {
                    format!("{name} is a worker, whose agents work on no other machine.")
                }
                None if self.machines().iter().any(|to| self.cell(&from, to) == Some(false)) => format!(
                    "{name} has no machine left to link to: every machine it does not link to is a controller, which \
                     takes no work from another machine."
                ),
                None => format!("{name} already links to every other machine."),
            },
        };
        self.said = Some((said, false));
    }

    /// No other key acts, so that nothing else is asked for while the link being made shows.
    fn link_key(&mut self, key: &KeyEvent) -> Option<MachinesPageChoice> {
        let (from, to) = self.linking.clone()?;
        match () {
            () if key.matches("escape") => self.linking = None,
            () if key.matches("left") || key.matches("right") => {
                if let Some(to) = beside(&self.unlinked(&from), &to, key.matches("left")) {
                    self.linking = Some((from, to));
                }
            }
            () if key.matches("enter") && key.kind != KeyEventKind::Repeat => {
                self.linking = None;
                return Some(self.ask(Asked::SetAgentLink { from, to, on: true }));
            }
            () => {}
        }
        None
    }

    /// Only ctrl+y, which is never text, confirms a question; any other key drops it, but a repeat of the held key that
    /// asked it.
    fn typed(&mut self, key: &KeyEvent) -> Option<MachinesPageChoice> {
        let (asking, typed) = self.asking.as_mut()?;
        let confirmed = match asking {
            MachinesPrompt::TurnOff(_, off) => Some(off.clone()),
            MachinesPrompt::StopAgents(from, to) => {
                Some(Asked::SetAgentLink { from: from.clone(), to: to.clone(), on: false })
            }
            MachinesPrompt::Controller(machine) => {
                Some(Asked::SetKind { machine: machine.clone(), kind: MachineKind::Controller })
            }
            MachinesPrompt::Revoke(id, _) => Some(Asked::Revoke(*id)),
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
                    MachinesPrompt::Address if is_pairing_link(typed) => {
                        read_pairing_link(typed).map(|(address, code)| MachinesPrompt::Name(address, code))
                    }
                    MachinesPrompt::Address => {
                        typed.parse().map(MachinesPrompt::Code).map_err(|_| ADDRESS_FAULT.to_owned())
                    }
                    MachinesPrompt::Code(address) => {
                        PairingCode::read(typed).map(|code| MachinesPrompt::Name(address, code)).map_err(str::to_owned)
                    }
                    MachinesPrompt::Name(address, code) => {
                        return Some(self.ask(Asked::Pair { name: typed.to_owned(), address, code }));
                    }
                    MachinesPrompt::Allowed => {
                        return Some(self.ask(Asked::Allow(typed.to_owned())));
                    }
                    MachinesPrompt::TurnOff(..)
                    | MachinesPrompt::StopAgents(..)
                    | MachinesPrompt::Controller(_)
                    | MachinesPrompt::Revoke(..) => {
                        unreachable!("a question is confirmed before")
                    }
                };
                match next {
                    Ok(next) => self.asking = Some((next, String::new())),
                    Err(why) => {
                        self.said = Some((format!("Cannot pair: {why}."), true));
                        // What was typed is not kept where it may hold a code, which it would show again.
                        let kept = if matches!(asking, MachinesPrompt::Address) && !is_pairing_link(typed) {
                            typed
                        } else {
                            ""
                        };
                        self.asking = Some((asking, kept.to_owned()));
                    }
                }
            }
            _ => {}
        }
        None
    }

    /// A set of a member's agent link becomes the one request out of its links.
    fn ask(&mut self, asked: Asked) -> MachinesPageChoice {
        (self.listed_since_asked, self.reached_since_asked, self.refused) = (false, false, None);
        MachinesPageChoice::Ask(vec![asked])
    }

    /// Where `held` is `None`, as for a set that failed, the links keep what they showed.
    fn answered_links(&mut self, ticket: Ticket, name: String, held: Option<Result<AgentLinksState, String>>) {
        self.keeping_cursor(|page| {
            let heard = page.heard.as_mut().and_then(|heard| heard.get_mut(&name));
            if let Some(heard) = heard.filter(|heard| heard.out.map(OutstandingRequest::ticket) == Some(ticket)) {
                heard.out = None;
                if held.is_some() {
                    heard.held = held;
                }
            }
        });
        self.still_asked();
    }

    fn machines(&self) -> Vec<Option<String>> {
        let members = self.members.iter().flatten();
        let reached = members.clone().filter(|member| member.can_be_dialed()).map(|member| Some(member.name.clone()));
        let mut machines: Vec<Option<String>> = std::iter::once(None).chain(reached).collect();
        let in_only = members.filter(|member| !member.can_be_dialed()).map(|member| Some(member.name.clone()));
        let pointed_at: Vec<_> =
            in_only.filter(|to| machines.iter().any(|from| self.cell(from, to) == Some(true))).collect();
        machines.extend(pointed_at);
        machines
    }

    /// A link the two machines' kinds decide is as they decide it, whatever the machine that keeps it last said of it.
    fn agent_links(&self, from: &Option<String>) -> Result<Vec<AgentLink>, Unshown> {
        let mut links = self.links_said(from)?;
        for link in &mut links {
            link.on = self.decided(from, &link.to).unwrap_or(link.on);
        }
        Ok(links)
    }

    fn links_said(&self, from: &Option<String>) -> Result<Vec<AgentLink>, Unshown> {
        let Some(name) = from else {
            return match (&self.members, self.lost) {
                (Some(members), false) => Ok(members
                    .iter()
                    .map(|member| AgentLink { to: Some(member.name.clone()), on: member.agent_link })
                    .collect()),
                _ => Err(Unshown::NotKnown("not yet told by the daemon".to_owned())),
            };
        };
        if self.member(name).is_some_and(|member| !member.can_be_dialed()) {
            return Err(Unshown::NotKnown(CANNOT_BE_DIALED.to_owned()));
        }
        let heard = self.heard.as_ref().and_then(|heard| heard.get(name));
        match heard.map(|heard| (&heard.held, matches!(heard.out, Some(OutstandingRequest::Read(_))))) {
            Some((Some(Ok(AgentLinksState::Known { links })), _)) => Ok(links.clone()),
            Some((Some(Ok(AgentLinksState::NotKnown { why })), _)) => {
                Err(Unshown::NotKnown(not_known(*why).to_owned()))
            }
            Some((Some(Err(reason)), _)) => Err(Unshown::NotKnown(reason.clone())),
            Some((None, true)) => Err(Unshown::Asking),
            Some((None, false)) | None => Err(Unshown::NotKnown("not asked, as r does".to_owned())),
        }
    }

    fn cell(&self, from: &Option<String>, to: &Option<String>) -> Option<bool> {
        self.agent_links(from).ok()?.into_iter().find(|link| link.to == *to).map(|link| link.on)
    }

    fn arrows(&self) -> Vec<(Option<String>, Option<String>)> {
        let machines = self.machines();
        let mut arrows = Vec::new();
        for from in &machines {
            let Ok(links) = self.agent_links(from) else { continue };
            let on = |to: &&Option<String>| links.iter().any(|link| link.to == **to && link.on);
            arrows.extend(machines.iter().filter(on).map(|to| (from.clone(), to.clone())));
        }
        arrows
    }

    /// The machines `from` could be linked to: those its link to is a switch, and off.
    fn unlinked(&self, from: &Option<String>) -> Vec<Option<String>> {
        let links = |to: &Option<String>| self.cell(from, to) == Some(false) && self.decided(from, to).is_none();
        self.machines().into_iter().filter(links).collect()
    }

    /// What the kinds of the two machines decide of the agent link from one to the other; `None` where it is a switch,
    /// or a kind is not known.
    fn decided(&self, from: &Option<String>, to: &Option<String>) -> Option<bool> {
        self.kind_of(from)?.link_to(self.kind_of(to)?).decided()
    }

    fn kind_of(&self, machine: &Option<String>) -> Option<MachineKind> {
        match machine {
            None => self.reachable.as_ref().map(|reachable| reachable.kind),
            Some(name) => self.member(name).map(|member| member.kind),
        }
    }

    fn boxed(&self) -> Option<String> {
        self.at_box.clone().filter(|name| self.machines().contains(&Some(name.clone())))
    }

    fn member(&self, name: &str) -> Option<&Member> {
        self.members.as_ref()?.iter().find(|member| member.name == name)
    }

    fn shown_member(&self) -> Option<&Member> {
        self.opened.as_ref().and_then(|(name, _)| self.member(name))
    }

    fn rows_in_order(&self) -> Vec<Row> {
        let Some(members) = &self.members else { return Vec::new() };
        let codes = self.unused().map(|code| Row::Code(code.id));
        let arrows = self.arrows().into_iter().map(|(from, to)| Row::Arrow(from, to));
        let links = match members.iter().any(Member::can_be_dialed) {
            true => std::iter::once(Row::Machines).chain(arrows).collect(),
            false => Vec::new(),
        };
        let (reached, in_only): (Vec<&Member>, Vec<&Member>) =
            members.iter().partition(|member| member.can_be_dialed());
        let members = reached.into_iter().chain(in_only).map(|member| Row::Member(member.name.clone()));
        let devices = self.outside().filter_map(|device| device.addresses.first().copied().map(Row::Device));
        [Row::Kind, Row::Reachable].into_iter().chain(codes).chain(members).chain(links).chain(devices).collect()
    }

    /// A member that listens nowhere the group knows of and that the daemon did not name is listed as a device too, as
    /// nothing tells which device it is.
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

    fn keys_now(&self) -> Vec<Hint> {
        match &self.asking {
            Some((MachinesPrompt::TurnOff(switch, _), _)) => {
                let turns = match switch {
                    Switch::Remove => "remove",
                    Switch::On | Switch::Kind => "switch off",
                };
                return vec![Hint::own("ctrl+y", turns), Hint::own("any other key", "keeps it")];
            }
            Some((MachinesPrompt::StopAgents(..), _)) => {
                return vec![Hint::own("ctrl+y", "turn off"), Hint::own("any other key", "keeps it")];
            }
            Some((MachinesPrompt::Controller(_), _)) => {
                return vec![Hint::own("ctrl+y", "make it a controller"), Hint::own("any other key", "keeps it")];
            }
            Some((MachinesPrompt::Revoke(..), _)) => {
                return vec![Hint::own("ctrl+y", "revoke"), Hint::own("any other key", "keeps it")];
            }
            Some((asking, _)) => {
                let enter = match asking {
                    MachinesPrompt::Name(..) => "pair",
                    MachinesPrompt::Allowed => "make the code",
                    _ => "next",
                };
                let keys = [Hint::own("enter", enter), Hint::own("esc", "cancel"), Hint::own("ctrl+u", "clear")];
                return keys.into_iter().chain([Hint::own("ctrl+c", "quit")]).collect();
            }
            None => {}
        }
        if self.linking.is_some() {
            let keys = [Hint::own("enter", "link"), Hint::own("←→", "to"), Hint::own("esc", "cancel")];
            return keys.into_iter().chain([Hint::own("ctrl+c", "quit")]).collect();
        }
        let mut keys = Vec::new();
        if let Some(on) = &self.choosing {
            if !self.busy() && self.reachable.is_some() && self.chosen_now(on).as_ref() != Some(on) {
                keys.push(Hint::own("enter", "set"));
            }
            keys.extend(MOVE_KEYS.iter().cloned());
            return keys;
        }
        if !self.busy() && self.members.is_some() {
            match (&self.opened, self.shown_member()) {
                (Some((_, switch)), Some(member)) => {
                    let does = match switch {
                        Switch::Remove => Some("remove"),
                        Switch::Kind => member.can_be_dialed().then_some("choose"),
                        Switch::On if is_on(member, *switch) => Some("switch off"),
                        Switch::On => Some("switch on"),
                    };
                    keys.extend(does.map(|does| Hint::own("enter", does)));
                }
                _ => match &self.cursor {
                    Some(Row::Kind) if self.reachable.is_some() => keys.push(Hint::own("enter", "choose")),
                    Some(Row::Reachable)
                        if self.reachable.as_ref().is_some_and(|said| said.kind != MachineKind::Controller) =>
                    {
                        keys.push(Hint::own("enter", "choose"));
                    }
                    Some(Row::Kind | Row::Reachable) => {}
                    Some(Row::Code(_)) => keys.push(Hint::own("enter", "revoke")),
                    Some(Row::Member(_)) => keys.push(Hint::own("enter", "open")),
                    Some(Row::Machines) => {
                        if !self.unlinked(&self.boxed()).is_empty() {
                            keys.push(Hint::own("enter", "link from here"));
                        }
                        keys.push(Hint::own("←→", "machine"));
                    }
                    Some(Row::Arrow(from, to)) => {
                        if self.decided(from, to).is_none() {
                            keys.push(Hint::own("enter", "turn off"));
                        }
                        if self.unlinked(to).contains(from) {
                            keys.push(Hint::own("b", "link back"));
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

    fn asked(&self, app: &App) -> Option<String> {
        let (asking, typed) = self.asking.as_ref()?;
        let question = match asking {
            MachinesPrompt::Address => "Address or pairing link: ".to_owned(),
            MachinesPrompt::Code(address) => format!("Pairing code from {address}: "),
            MachinesPrompt::Name(address, _) => format!("Name to know {address} by: "),
            MachinesPrompt::Allowed => "Name to know the machine that pairs with the code by: ".to_owned(),
            MachinesPrompt::Controller(None) => {
                return Some(
                    "Make this machine a controller? Its daemon stops listening, and the other machines of its group \
                     lose their links to it and can no longer dial it."
                        .to_owned(),
                );
            }
            MachinesPrompt::Controller(Some(name)) => {
                let name = one_line(app, name);
                return Some(format!(
                    "Make {name} a controller? Its daemon stops listening, every link to it ends, and its kind is \
                     changed from then on only on {name} itself."
                ));
            }
            MachinesPrompt::Revoke(id, name) => {
                let name = one_line(app, name);
                return Some(format!("Revoke code {id} for {name}? No machine can pair with it then."));
            }
            MachinesPrompt::StopAgents(from, to) => {
                let agents = from
                    .as_deref()
                    .map_or_else(|| "agents here".to_owned(), |from| format!("agents on {}", one_line(app, from)));
                let to = to.as_deref().map_or_else(|| "this machine".to_owned(), |to| one_line(app, to));
                return Some(format!(
                    "Stop {agents} starting work on {to}? A task delegated there already runs to its end."
                ));
            }
            MachinesPrompt::TurnOff(switch, _) => {
                let shown = self.shown_member();
                let name = one_line(app, shown.map_or("", |member| &member.name));
                return Some(match switch {
                    Switch::On => format!(
                        "Switch off {name}? Tasks delegated there from this machine are told to stop, and its \
                         threads no longer show here."
                    ),
                    Switch::Kind => return None,
                    Switch::Remove => {
                        let removes = format!(
                            "Remove {name} from the group? It is removed for every machine in the group, each link to \
                             it ends, and it keeps a group of itself alone."
                        );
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

    /// `now` is seconds since the Unix epoch.
    pub fn draw(&mut self, app: &App, now: u64, down: impl Fn(&str) -> Option<Disconnected>) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
        self.notice.fg(theme.muted);
        self.prompt.fg(theme.foreground);
        self.at(now);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let confirming = self.asking.as_ref().is_some_and(|(asking, _)| asking.confirms());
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
        // A reason from the daemon can be long, so it is broken into lines rather than cut.
        let noticed = said.as_ref().map_or(Vec::new(), |(said, _)| wrapped(app, said, inside));
        self.notice.visible(!noticed.is_empty()).set_text(noticed.join("\n"));
        if let Some((_, refusing)) = said {
            self.notice.fg(if refusing { theme.error } else { theme.muted });
        }
        let named = match confirming {
            true => self.named.asked(app, &self.keys_now(), usize::from(width)),
            false => self.named.row(app, self.keys_now(), usize::from(width)),
        };
        self.keys.set_text(named);
        let mut lines = Lines { app, theme, inside, drawn: Vec::new(), rows: Vec::new(), parts: Vec::new() };
        match (&self.members, self.shown_member(), &self.choosing) {
            (None, _, _) => lines.said("Asking the daemon which machines are in this machine's group.", 0),
            (Some(_), _, Some(on)) => self.choice_lines(&mut lines, on),
            (Some(_), Some(member), None) => self.view_lines(&mut lines, member, &down),
            (Some(members), None, None) => self.list_lines(&mut lines, members, &down),
        }
        self.rows.clear();
        let room = usize::from(height).saturating_sub(1 + self.named.rows() + asked.len() + noticed.len());
        let kept: Vec<usize> = (0..lines.drawn.len()).filter(|at| lines.drawn[*at].0).collect();
        let kept = kept.first().zip(kept.last()).map(|(first, last)| *first..last + 1);
        let shown = self.window.show(lines.drawn.len(), room, self.marked().zip(kept));
        for (_, line) in &lines.drawn[shown] {
            self.rows.add(line);
        }
        for (mark, row) in lines.rows {
            self.window.row(&row, mark);
        }
        for (mark, part) in lines.parts {
            self.window.row(&part, mark);
        }
    }

    fn list_lines(&self, lines: &mut Lines, members: &[Member], down: &impl Fn(&str) -> Option<Disconnected>) {
        let (app, muted) = (lines.app, Some(lines.theme.muted));
        lines.text("This machine");
        let untold = || ("not yet told by the daemon".to_owned(), muted);
        let chosen = Some(self.cursor == Some(Row::Kind));
        let label = pad(app, "Kind", LABEL);
        match &self.reachable {
            Some(Reachability { kind, .. }) => {
                let parts =
                    [(label, None), (kind_title(*kind).to_owned(), None), (kind_shortly(*kind).to_owned(), muted)];
                lines.add(chosen, &parts, None);
                lines.on(Mark::Row(Row::Kind));
            }
            None => lines.add(chosen, &[(label, None), untold()], None),
        }
        let chosen = Some(self.cursor == Some(Row::Reachable));
        let label = pad(app, "Can be reached by", LABEL);
        match &self.reachable {
            Some(Reachability { kind, by, listening }) => {
                let room = lines.inside.saturating_sub(4 + LABEL + 3);
                let value = match (kind, by) {
                    (MachineKind::Controller, _) => ("No machine, as a controller".to_owned(), muted),
                    (MachineKind::Worker | MachineKind::Both, None) => {
                        ("No machine yet: nowhere to listen".to_owned(), muted)
                    }
                    (MachineKind::Worker | MachineKind::Both, Some(by)) => match reachable_by(*by) {
                        full if columns(app, full) <= room => (full.to_owned(), None),
                        _ => (reachable_by_shortly(*by).to_owned(), None),
                    },
                };
                lines.add(chosen, &[(label, None), value], None);
                lines.on(Mark::Row(Row::Reachable));
                let listens = addresses_or(listening, "nowhere");
                lines.add(None, &[("    Listens for other machines at".to_owned(), muted), (listens, None)], None);
            }
            None => lines.add(chosen, &[(label, None), untold()], None),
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
            lines.on(Mark::Row(Row::Code(code.id)));
        }
        lines.text("");
        lines.text("Connected devices");
        let (reached, in_only): (Vec<&Member>, Vec<&Member>) =
            members.iter().partition(|member| member.can_be_dialed());
        let kinds = members.iter().map(|member| columns(app, kind_title(member.kind))).max().unwrap_or(0);
        let named: Vec<[String; 2]> =
            reached.iter().map(|member| [one_line(app, &member.name), addresses_or(&member.addresses, "")]).collect();
        let widths = [0, 1].map(|column| named.iter().map(|cells| columns(app, &cells[column])).max().unwrap_or(0));
        for (member, [name, addresses]) in reached.iter().zip(named) {
            let chosen = self.cursor.as_ref() == Some(&Row::Member(member.name.clone()));
            let disconnected = down(&member.name);
            let (word, color) = stands(lines.theme, member, disconnected.as_ref());
            let why = disconnected.map(|disconnected| format!(": {}", shown_reason(app, &disconnected.reason)));
            let parts = [
                (pad(app, &name, widths[0]), None),
                (pad(app, kind_title(member.kind), kinds), muted),
                (pad(app, &addresses, widths[1]), muted),
                (word + &why.unwrap_or_default(), color),
            ];
            lines.add(Some(chosen), &parts, None);
            lines.on(Mark::Row(Row::Member(member.name.clone())));
        }
        if reached.is_empty() {
            lines.said("None yet: enter on a device below connects it, and p pairs with one by code.", 4);
        }
        if !in_only.is_empty() {
            lines.text("");
            let note = format!("{CANNOT_BE_DIALED}, so nothing here reaches it");
            lines.add(None, &[("Reaches in only".to_owned(), None), (note, muted)], None);
            let width = in_only.iter().map(|member| columns(app, &one_line(app, &member.name))).max().unwrap_or(0);
            for member in in_only {
                let chosen = self.cursor.as_ref() == Some(&Row::Member(member.name.clone()));
                let parts = [
                    (pad(app, &one_line(app, &member.name), width), None),
                    (pad(app, kind_title(member.kind), kinds), muted),
                    (self.connected(member), muted),
                ];
                lines.add(Some(chosen), &parts, None);
                lines.on(Mark::Row(Row::Member(member.name.clone())));
            }
        }
        if !reached.is_empty() {
            self.links_lines(lines);
        }
        let made = self.code.as_ref().and_then(|made| Some((made, self.unused().find(|code| code.id == made.id)?)));
        if let Some((code, listed)) = made {
            lines.text("");
            let name = one_line(app, &listed.name);
            lines.text(&format!("Code {} for {name} to pair with this machine, good once:", listed.id));
            lines.text(&format!("    {}", code.code.written()));
            match &self.reachable {
                None => lines.said("Not yet told by the daemon where it listens, so no pairing link shows.", 0),
                Some(Reachability { kind: MachineKind::Controller, .. }) => lines.said(
                    "No machine can pair with the code while this machine is a controller, which listens nowhere: \
                     Kind, above, changes that.",
                    0,
                ),
                Some(Reachability { listening, .. }) if listening.is_empty() => lines.said(
                    "This daemon listens at no address yet, so no machine can pair with the code until it does: its \
                     pairing links show here then.",
                    0,
                ),
                Some(Reachability { listening, .. }) => {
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
        let heading = [("On your tailnet, not connected".to_owned(), None)].into_iter().chain(again);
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
                        true => ("online".to_owned(), Some(lines.theme.success)),
                        false => ("offline".to_owned(), Some(lines.theme.warning)),
                    };
                    let parts =
                        [(pad(app, &one_line(app, &device.name), width), None), (addresses.join(", "), muted), online];
                    lines.add(row.as_ref().map(|row| self.cursor.as_ref() == Some(row)), &parts, None);
                    if let Some(row) = row {
                        lines.on(Mark::Row(row));
                    }
                }
                if devices.is_empty() {
                    lines.said("None: every other device signed in to Tailscale as your user is connected.", 4);
                }
            }
        }
    }

    fn links_lines(&self, lines: &mut Lines) {
        let (app, muted) = (lines.app, Some(lines.theme.muted));
        lines.text("");
        let again = self
            .heard
            .iter()
            .flatten()
            .any(|(_, heard)| matches!(heard.out, Some(OutstandingRequest::Read(_))) && heard.held.is_some());
        let again = again.then(|| ("asking again".to_owned(), muted));
        let note = "an arrow lets a machine's agents start work where it points".to_owned();
        let heading = [("Agent links".to_owned(), None), (note, muted)].into_iter().chain(again);
        lines.add(None, &heading.collect::<Vec<_>>(), None);
        let machines = self.machines();
        let held: Vec<_> = machines.iter().map(|machine| self.agent_links(machine)).collect();
        let names: Vec<String> = machines.iter().map(|machine| one_line(app, named(machine))).collect();
        let fits = lines.inside.saturating_sub(4 + BOX_GAP * (machines.len() - 1)) / machines.len();
        let longest = names.iter().map(|name| columns(app, name).min(BOX_NAME));
        let longest = longest.chain(held.iter().map(|held| columns(app, &links_out(held, false)))).max().unwrap_or(0);
        let inside = longest.min(fits.saturating_sub(columns(app, "│  │"))).max(1);
        let states: Vec<Part> = held
            .iter()
            .map(|held| {
                let state = Some(links_out(held, false)).filter(|state| columns(app, state) <= inside);
                (state.unwrap_or_else(|| links_out(held, true)), held.is_err().then_some(lines.theme.muted))
            })
            .collect();
        let rule = |glyph: &str, width: usize| glyph.repeat(width / columns(app, glyph).max(1));
        let left = inside.div_ceil(2);
        let right = inside + 1 - left;
        let top = format!("╭{}╮", rule("─", inside + 2));
        let bottom = format!("╰{}┬{}╯", rule("─", left), rule("─", right));
        let placed = |machine: usize| machine * (columns(app, &top) + BOX_GAP);
        let lifeline = columns(app, &format!("╰{}", rule("─", left)));
        let lifelines: Vec<usize> = (0..machines.len()).map(|machine| placed(machine) + lifeline).collect();
        let on_boxes = self.cursor == Some(Row::Machines);
        let boxed = on_boxes.then(|| self.boxed());
        let filled = |text: &str| pad(app, &cut_end(app, text, inside), inside);
        for line in 0..4 {
            let mut drawing = Drawing::new(app);
            for (at, machine) in machines.iter().enumerate() {
                let from = drawing.at(placed(at));
                match line {
                    0 => drawing.put(top.clone(), None),
                    1 => drawing.put(format!("│ {} │", filled(&names[at])), None),
                    2 => drawing
                        .put("│ ".to_owned(), None)
                        .put(filled(&states[at].0), states[at].1)
                        .put(" │".to_owned(), None),
                    _ => drawing.put(bottom.clone(), None),
                };
                drawing.click(from, Mark::Box(machine.clone()));
                if boxed.as_ref() == Some(machine) {
                    drawing.mark(from);
                }
            }
            let cursor = match (on_boxes, line) {
                (false, _) => Cursor::Off,
                (true, 1) => Cursor::On,
                (true, _) => Cursor::Beside,
            };
            lines.drawn(cursor, drawing);
        }
        let arrow = |from: &Option<String>, to: &Option<String>, shaft: &str, marked: bool| {
            let lifeline_of = |machine| machines.iter().position(|each| each == machine).map(|at| lifelines[at]);
            let (tail, head) = (lifeline_of(from)?, lifeline_of(to)?);
            let (start, end) = (tail.min(head), tail.max(head));
            let shaft = rule(shaft, (end - start).saturating_sub(1));
            let mut drawing = Drawing::new(app);
            for lifeline in lifelines.iter().filter(|lifeline| **lifeline < start) {
                drawing.at(*lifeline);
                drawing.put("┆".to_owned(), muted);
            }
            let from = drawing.at(start);
            drawing.put(if head > tail { format!("●{shaft}►") } else { format!("◄{shaft}●") }, None);
            if marked {
                drawing.mark(from);
            }
            for lifeline in lifelines.iter().filter(|lifeline| **lifeline > end) {
                drawing.at(*lifeline);
                drawing.put("┆".to_owned(), muted);
            }
            Some(drawing)
        };
        let arrows = self.arrows();
        for (from, to) in &arrows {
            let chosen = self.cursor.as_ref() == Some(&Row::Arrow(from.clone(), to.clone()));
            if let Some(drawing) = arrow(from, to, "─", chosen) {
                lines.drawn(if chosen { Cursor::On } else { Cursor::Off }, drawing);
                lines.on(Mark::Row(Row::Arrow(from.clone(), to.clone())));
            }
        }
        if let Some((from, to)) = &self.linking
            && let Some(drawing) = arrow(from, to, "╌", true)
        {
            lines.drawn(Cursor::Following, drawing);
        }
        let not_known: Vec<String> = machines
            .iter()
            .zip(&held)
            .filter_map(|(machine, held)| match held {
                Err(Unshown::NotKnown(why)) => {
                    let why = why.trim_end_matches('.');
                    Some(format!("{}'s links are not known: {why}.", one_line(app, named(machine))))
                }
                _ => None,
            })
            .collect();
        for (at, said) in not_known.iter().enumerate() {
            let again = if at + 1 == not_known.len() { " r asks again." } else { "" };
            lines.said(&format!("{said}{again}"), 4);
        }
        if arrows.is_empty() && self.linking.is_none() && held.iter().all(Result::is_ok) {
            lines.said("No links yet: enter on a machine starts one from it.", 4);
        }
    }

    fn choice_lines(&self, lines: &mut Lines, on: &Choosing) {
        let muted = Some(lines.theme.muted);
        let heading = match on {
            Choosing::Reach(_) => {
                let listening = self.reachable.as_ref().map_or(&[][..], |reachable| &reachable.listening[..]);
                let listens = match listening {
                    [] => "listens nowhere".to_owned(),
                    addresses => format!("listens at {}", addresses_or(addresses, "")),
                };
                vec![("Can be reached by".to_owned(), None), (listens, muted)]
            }
            Choosing::Kind(None, _) => vec![("Kind of this machine".to_owned(), None)],
            Choosing::Kind(Some(name), _) => {
                let set = "set by asking it, while it can be dialed".to_owned();
                vec![(format!("Kind of {}", one_line(lines.app, name)), None), (set, muted)]
            }
        };
        lines.add(None, &heading, None);
        lines.text("");
        let now = self.chosen_now(on);
        for choice in on.among() {
            let mark = if now.as_ref() == Some(&choice) { "●" } else { "○" };
            let (title, means) = match &choice {
                Choosing::Reach(by) => (reachable_by(*by), lets_in(*by)),
                Choosing::Kind(_, kind) => (kind_title(*kind), kind_means(*kind)),
            };
            lines.add(Some(*on == choice), &[(format!("{mark} {title}"), None)], None);
            lines.on(Mark::Choice(choice.clone()));
            lines.said(means, 6);
            if let Some((_, reason)) = self.refused.as_ref().filter(|(refused, _)| *refused == choice) {
                lines.said_in(&format!("Cannot set it: {reason}"), 6, lines.theme.error);
            }
        }
    }

    fn view_lines(&self, lines: &mut Lines, member: &Member, down: &impl Fn(&str) -> Option<Disconnected>) {
        let (app, muted) = (lines.app, Some(lines.theme.muted));
        let name = one_line(app, &member.name);
        let reached = member.can_be_dialed();
        let disconnected = down(&member.name).filter(|_| reached);
        let stood = reached.then(|| {
            [(addresses_or(&member.addresses, ""), muted), stands(lines.theme, member, disconnected.as_ref())]
        });
        let heading = [(name.clone(), None)].into_iter().chain(stood.into_iter().flatten());
        lines.add(None, &heading.collect::<Vec<_>>(), None);
        if let Some(disconnected) = disconnected {
            lines.said(&shown_reason(app, &disconnected.reason), 0);
        }
        lines.said(&self.connected(member), 0);
        if !reached {
            let why = match member.kind {
                MachineKind::Controller => "is a controller, which listens nowhere",
                MachineKind::Worker | MachineKind::Both => "has not said where it listens",
            };
            lines.said(
                &format!(
                    "{name} {why}, so nothing here reaches it. It links to this machine where it can, and learns of \
                     the group as it does."
                ),
                0,
            );
        }
        if let Some(unreached) = self.unreached(&name) {
            lines.said(&unreached, 0);
        }
        lines.text("");
        for switch in SWITCHES {
            let (title, value, means) = match switch {
                Switch::On => {
                    let (value, means) = match is_on(member, switch) {
                        true => {
                            ("Yes", "off keeps it in the group, and links nothing here to it until it is switched on")
                        }
                        false => {
                            ("No ", "in the group, but not linked from here: no threads shown, no agent works there")
                        }
                    };
                    ("Switched on", Some(value), means)
                }
                Switch::Kind => {
                    let means = if reached { kind_shortly(member.kind) } else { "as the group last heard it" };
                    ("Kind", Some(kind_title(member.kind)), means)
                }
                Switch::Remove => ("Remove from the group", None, "for every machine in the group"),
            };
            let mut parts = vec![(pad(app, title, 24), None)];
            parts.extend(value.map(|value| (value.to_owned(), None)));
            parts.push((means.to_owned(), muted));
            let chosen = self.opened.as_ref().is_some_and(|(_, on)| *on == switch);
            lines.add(Some(chosen), &parts, None);
            lines.on(Mark::Switch(switch));
        }
    }

    fn connected(&self, member: &Member) -> String {
        match (member.connected, member.last_connected) {
            _ if self.lost => "Not yet told by the daemon whether it is connected".to_owned(),
            (true, Some(since)) => format!("Connected for {}", lasting(self.now.saturating_sub(since))),
            (true, None) => "Connected".to_owned(),
            (false, Some(at)) => format!("Last connected at {}", clock(at)),
            (false, None) => "Not connected yet".to_owned(),
        }
    }

    fn unreached(&self, name: &str) -> Option<String> {
        match &self.reachable {
            Some(Reachability { kind: MachineKind::Controller, .. }) => Some(format!(
                "Nothing can reach this machine while it is a controller: {name} stays in the group, and links again \
                 once Kind, the page's first row, is Both."
            )),
            Some(Reachability { listening, .. }) if listening.is_empty() => {
                Some(format!("This machine listens at no address yet, so {name} cannot reach it until it does."))
            }
            _ => None,
        }
    }
}

struct Lines<'a> {
    app: &'a App,
    theme: Theme,
    inside: usize,
    drawn: Vec<(bool, View)>,
    rows: Vec<(Mark, View)>,
    parts: Vec<(Mark, Text)>,
}

type Part = (String, Option<Color>);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cursor {
    Off,
    On,
    Beside,
    Following,
}

impl Lines<'_> {
    fn add(&mut self, chosen: Option<bool>, parts: &[Part], right: Option<Part>) {
        let cursor = chosen.map(|chosen| if chosen { Cursor::On } else { Cursor::Off });
        self.line(cursor, parts, right, 0..0, "   ", &[]);
    }

    fn on(&mut self, mark: Mark) {
        if let Some((_, line)) = self.drawn.last() {
            self.rows.push((mark, line.clone()));
        }
    }

    fn drawn(&mut self, cursor: Cursor, drawing: Drawing) {
        self.line(Some(cursor), &drawing.parts, None, drawing.marked, "", &drawing.clicks);
    }

    fn line(
        &mut self,
        cursor: Option<Cursor>,
        parts: &[Part],
        right: Option<Part>,
        marked: Range<usize>,
        gap: &str,
        clicks: &[(Range<usize>, Mark)],
    ) {
        let app = self.app;
        let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
        let mut room = self.inside;
        if let Some(cursor) = cursor {
            if matches!(cursor, Cursor::On | Cursor::Beside) {
                view.bg(self.theme.highlight_bg);
            }
            let mark = if cursor == Cursor::On { "  › " } else { "    " };
            view.add(&Text::new(app, mark).shrink(0.0).wrap(WrapMode::None));
            room = room.saturating_sub(4);
        }
        let kept = right.as_ref().map_or(0, |(right, _)| columns(app, right) + 3);
        room = room.saturating_sub(kept);
        let shown = |text: String, color: Option<Color>| {
            let text = Text::new(app, text).wrap(WrapMode::None);
            color.map_or(text.clone(), |color| text.fg(color))
        };
        for (at, (part, color)) in parts.iter().enumerate() {
            if at > 0 && !gap.is_empty() {
                let gap = cut_end(app, gap, room);
                room = room.saturating_sub(columns(app, &gap));
                view.add(&shown(gap, None));
            }
            let part = cut_end(app, part, room);
            room = room.saturating_sub(columns(app, &part));
            let text = shown(part, *color);
            if marked.contains(&at) {
                text.fg(self.theme.highlight_fg).bg(self.theme.selection_bg);
            }
            if let Some((_, mark)) = clicks.iter().find(|(parts, _)| parts.contains(&at)) {
                self.parts.push((mark.clone(), text.clone()));
            }
            view.add(&text);
        }
        if let Some((right, color)) = right {
            view.add(&shown(format!("{}{right}", " ".repeat(room + kept - columns(app, &right))), color));
        }
        self.drawn.push((matches!(cursor, Some(Cursor::On | Cursor::Beside | Cursor::Following)), view));
    }

    fn text(&mut self, text: &str) {
        self.add(None, &[(text.to_owned(), None)], None);
    }

    fn said(&mut self, said: &str, indent: usize) {
        self.said_in(said, indent, self.theme.muted);
    }

    fn said_in(&mut self, said: &str, indent: usize, color: Color) {
        for piece in wrapped(self.app, said, self.inside.saturating_sub(indent)) {
            self.add(None, &[(format!("{}{piece}", " ".repeat(indent)), Some(color))], None);
        }
    }
}

struct Drawing<'a> {
    app: &'a App,
    parts: Vec<Part>,
    end: usize,
    marked: Range<usize>,
    clicks: Vec<(Range<usize>, Mark)>,
}

impl<'a> Drawing<'a> {
    fn new(app: &'a App) -> Self {
        Self { app, parts: Vec::new(), end: 0, marked: 0..0, clicks: Vec::new() }
    }

    fn at(&mut self, column: usize) -> usize {
        if column > self.end {
            self.parts.push((" ".repeat(column - self.end), None));
            self.end = column;
        }
        self.parts.len()
    }

    fn put(&mut self, text: String, color: Option<Color>) -> &mut Self {
        self.end += columns(self.app, &text);
        self.parts.push((text, color));
        self
    }

    fn click(&mut self, from: usize, mark: Mark) {
        self.clicks.push((from..self.parts.len(), mark));
    }

    fn mark(&mut self, from: usize) {
        self.marked = from..self.parts.len();
    }
}

fn stands(theme: Theme, member: &Member, disconnected: Option<&Disconnected>) -> Part {
    match disconnected {
        _ if member.off => ("switched off".to_owned(), Some(theme.muted)),
        Some(disconnected) => {
            let word = if disconnected.retrying { "reconnecting" } else { "disconnected" };
            (word.to_owned(), Some(theme.warning))
        }
        None => ("connected".to_owned(), Some(theme.success)),
    }
}

fn addresses_or(addresses: &[SocketAddr], none: &str) -> String {
    match addresses {
        [] => none.to_owned(),
        addresses => addresses.iter().map(SocketAddr::to_string).collect::<Vec<_>>().join(", "),
    }
}

fn kind_title(kind: MachineKind) -> &'static str {
    match kind {
        MachineKind::Controller => "Controller",
        MachineKind::Worker => "Worker",
        MachineKind::Both => "Both",
    }
}

fn kind_shortly(kind: MachineKind) -> &'static str {
    match kind {
        MachineKind::Controller => "sends work, takes none",
        MachineKind::Worker => "takes work, sends none",
        MachineKind::Both => "sends and takes work",
    }
}

fn kind_means(kind: MachineKind) -> &'static str {
    match kind {
        MachineKind::Controller => {
            "Sat at, and sends work. Its daemon listens nowhere, the links other machines hold to it end, and no agent \
             may be delegated to it. A new thread starts on another machine unless this one is picked."
        }
        MachineKind::Worker => {
            "Takes work, and sends none. The agents of every other machine of its group work on it, with no agent \
             link to turn on, and its own agents work on no other machine. A new thread starts on it only where it is \
             picked."
        }
        MachineKind::Both => {
            "Sat at, and takes work too. The other machines of its group link to it and run threads on it, and their \
             agents work on it where an agent link is on."
        }
    }
}

/// Said of a member that cannot be dialed.
fn kind_set_there(name: &str) -> String {
    let name = printable_line(name);
    format!("{name} cannot be dialed, so its kind is set on {name} itself, and shows here as the group last heard it.")
}

fn reachable_by(by: ReachableBy) -> &'static str {
    match by {
        ReachableBy::Code => "Machines paired by code",
        ReachableBy::Tailscale => "Your Tailscale devices, and machines paired by code",
    }
}

fn reachable_by_shortly(by: ReachableBy) -> &'static str {
    match by {
        ReachableBy::Tailscale => "Your Tailscale devices, and by code",
        by => reachable_by(by),
    }
}

fn lets_in(by: ReachableBy) -> &'static str {
    match by {
        ReachableBy::Code => "A machine that pairs with a code made here, and the other members of its group.",
        ReachableBy::Tailscale => "As by code, and also your devices on Tailscale, which pair with no code.",
    }
}

fn links_out(held: &Result<Vec<AgentLink>, Unshown>, shortly: bool) -> String {
    let on = |links: &[AgentLink]| links.iter().filter(|link| link.on).count();
    match (held, shortly) {
        (Ok(links), false) if on(links) == 0 => "no links out".to_owned(),
        (Ok(links), false) if on(links) == 1 => "1 link out".to_owned(),
        (Ok(links), false) => format!("{} links out", on(links)),
        (Ok(links), true) if on(links) == 0 => "none out".to_owned(),
        (Ok(links), true) => format!("{} out", on(links)),
        (Err(Unshown::Asking), _) => "asking".to_owned(),
        (Err(Unshown::NotKnown(_)), false) => "not known".to_owned(),
        (Err(Unshown::NotKnown(_)), true) => "unknown".to_owned(),
    }
}

fn named(machine: &Option<String>) -> &str {
    machine.as_deref().unwrap_or(THIS_MACHINE)
}

fn beside<T: Clone + PartialEq>(among: &[T], from: &T, left: bool) -> Option<T> {
    let at = among.iter().position(|each| each == from)?;
    let to = if left { at.saturating_sub(1) } else { (at + 1).min(among.len() - 1) };
    among.get(to).cloned()
}

/// Whether enter on the switch takes something away, which is confirmed first.
fn is_on(member: &Member, switch: Switch) -> bool {
    match switch {
        Switch::On => !member.off,
        Switch::Kind => false,
        Switch::Remove => true,
    }
}

fn member_at(member: &Member, ip: IpAddr) -> bool {
    member.addresses.iter().any(|address| address.ip() == ip)
}

fn pad(app: &App, text: &str, width: usize) -> String {
    format!("{text}{}", " ".repeat(width.saturating_sub(columns(app, text))))
}

impl MachinesPage {
    /// What the screen does once the page has asked something.
    pub fn chose(&mut self, chosen: Option<MachinesPageChoice>, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        match chosen {
            Some(MachinesPageChoice::Back) => DialogOutcome::Settings(None),
            Some(MachinesPageChoice::Ask(asks)) => {
                self.send_asks(asks, around);
                DialogOutcome::Took
            }
            None => DialogOutcome::Took,
        }
    }
}

/// It owns no command, and hears what it asked of the group.
impl Feature for MachinesPage {
    fn heard(&mut self, app: &App, ticket: Ticket, _: Machine, answer: Answer, _: &mut dyn Context) {
        if let Answer::Response(response) = answer {
            self.answered(app, ticket, response);
        }
    }

    /// Each telling of the group or of the reachability is taken, open or not, whether or not it differs, as what was
    /// asked waits for the telling after it.
    fn refresh(&mut self, _: &App, cx: &mut dyn Context) -> bool {
        let told = cx.daemons().group_told();
        let (listed, reached) = (told.0 != self.told.0, told.1 != self.told.1);
        self.told = told;
        if listed && let Some(MachinesListed { members, dialed_at, codes }) = cx.daemons().machines_listed().cloned() {
            self.listed(members, dialed_at, codes, cx);
        }
        if reached && let Some(reachable) = cx.daemons().reachability().cloned() {
            self.reached(reachable, cx);
        }
        listed || reached
    }
}

impl Dialog for MachinesPage {
    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, among the machines", self.named.all())
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        self.view.visible(true);
        Dialog::draw(self, app, around);
    }

    fn hide(&mut self) {
        self.view.visible(false);
    }

    fn key(&mut self, _: &App, key: &KeyEvent, _: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let chosen = MachinesPage::key(self, key);
        self.chose(chosen, around)
    }

    /// Not while the page asks for something, which enter would answer.
    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        let mark = self.window.pointed(row).filter(|_| self.asking.is_none())?;
        if let Some((from, _)) = self.linking.clone() {
            let Mark::Box(to) = mark else { return None };
            if !self.unlinked(&from).contains(&to) {
                return None;
            }
            self.linking = Some((from, to));
            return Some(PointerAction::enter());
        }
        match mark {
            Mark::Row(row) => self.cursor = Some(row),
            Mark::Box(machine) => (self.cursor, self.at_box) = (Some(Row::Machines), machine),
            Mark::Switch(switch) => self.opened = Some((self.opened.take()?.0, switch)),
            Mark::Choice(on) => self.choosing = Some(on),
        }
        Some(PointerAction::enter())
    }

    fn paste(&mut self, _: &App, text: &str) -> DialogOutcome {
        if let Some((asking, typed)) = &mut self.asking
            && !asking.confirms()
        {
            typed.extend(text.chars().filter(|char| !matches!(char, '\n' | '\r')));
        }
        DialogOutcome::Took
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        MachinesPage::draw(self, app, around.now(), |name| around.disconnected(name));
    }

    fn feature(&self) -> Option<&dyn Feature> {
        Some(self)
    }

    fn feature_mut(&mut self) -> Option<&mut dyn Feature> {
        Some(self)
    }
}

#[cfg(test)]
mod tests {
    use crate::screen::StartPage;
    use crate::testing::{Reconnected, in_settings, machines_asked, settled, starting};
    use lithium_client::link::{Disconnected, MachinesReply};
    use lithium_protocol::GroupUpdate;
    use lithium_protocol::machines::{
        AgentLink, AgentLinksState, MachineAgentLinks, MachineKind, MachinesAnswer, MachinesRequest, Member,
        ReachableBy, UnknownLinksReason,
    };
    use opentui::testing::TestApp;

    fn line<'a>(frame: &'a str, text: &str) -> &'a str {
        frame.lines().find(|line| line.contains(text)).unwrap_or_else(|| panic!("no {text:?} in\n{frame}"))
    }

    type Pairs = Vec<(String, String)>;

    fn drawn(frame: &str) -> (Pairs, Pairs) {
        let lines: Vec<Vec<char>> = frame.lines().map(|line| line.chars().collect()).collect();
        let heading = lines.iter().position(|line| line.iter().collect::<String>().contains("Agent links")).unwrap();
        let top = heading + 1;
        let starts: Vec<usize> = (0..lines[top].len()).filter(|at| lines[top][*at] == '╭').collect();
        let ends: Vec<usize> = (0..lines[top].len()).filter(|at| lines[top][*at] == '╮').collect();
        let inside = |line: usize, at: usize| -> String {
            lines[line][starts[at] + 1..ends[at]].iter().collect::<String>().trim().to_owned()
        };
        let boxes = (0..starts.len()).map(|at| (inside(top + 1, at), inside(top + 2, at))).collect();
        let lifelines: Vec<usize> = starts
            .iter()
            .zip(&ends)
            .map(|(start, end)| (*start..*end).find(|at| lines[top + 3][*at] == '┬').unwrap())
            .collect();
        let named = |column: usize| inside(top + 1, lifelines.iter().position(|at| *at == column).unwrap());
        let mut arrows = Vec::new();
        for line in lines[top + 4..].iter().take_while(|line| line.contains(&'●')) {
            let at = |glyphs: &[char]| line.iter().position(|glyph| glyphs.contains(glyph)).unwrap();
            if !line.contains(&'╌') {
                arrows.push((named(at(&['●'])), named(at(&['►', '◄']))));
            }
        }
        (boxes, arrows)
    }

    fn arrows(frame: &str) -> Pairs {
        drawn(frame).1
    }

    fn pairs(named: &[(&str, &str)]) -> Pairs {
        named.iter().map(|(from, to)| ((*from).to_owned(), (*to).to_owned())).collect()
    }

    fn member(name: &str) -> Member {
        let addresses = vec!["192.0.2.7:7300".parse().unwrap()];
        Member {
            name: name.to_owned(),
            addresses,
            kind: MachineKind::Both,
            off: false,
            agent_link: false,
            connected: false,
            last_connected: None,
        }
    }

    fn listed(members: Vec<Member>) -> GroupUpdate {
        GroupUpdate::Machines { members, dialed_at: Vec::new(), codes: Vec::new() }
    }

    fn read(name: &str) -> MachinesRequest {
        MachinesRequest::AgentLinks { machine: Some(name.to_owned()) }
    }

    fn links_of(name: &str, links: &[(Option<&str>, bool)]) -> MachinesAnswer {
        let links = links.iter().map(|(to, on)| AgentLink { to: to.map(str::to_owned), on: *on }).collect();
        MachinesAnswer::AgentLinks(MachineAgentLinks {
            machine: Some(name.to_owned()),
            held: AgentLinksState::Known { links },
        })
    }

    /// So that each request is answered by what it asks for, whatever order the page asks in.
    struct Asked(Vec<(u64, MachinesRequest)>);

    impl Asked {
        fn new() -> Self {
            machines_asked();
            Self(Vec::new())
        }

        fn answer(&mut self, app: &TestApp, asked: &MachinesRequest, answer: MachinesAnswer) {
            self.0.extend(machines_asked());
            let found = self.0.iter().rev().find(|(_, each)| each == asked);
            let (request, _) = found.unwrap_or_else(|| panic!("the page never asked {asked:?}"));
            app.proxy().send(MachinesReply { request: *request, answer: Ok(answer) }).unwrap();
        }
    }

    #[test]
    fn each_link_shows_as_its_machine_holds_it_and_a_machine_not_heard_from_shows_none() {
        let (app, _) = starting(100, 40, StartPage::Home { agent: None });
        let mut asked = Asked::new();
        in_settings(&app, &["Environments"]);
        asked.answer(&app, &MachinesRequest::Refresh, MachinesAnswer::Tailnet { devices: Vec::new() });
        let mut members = vec![member("framework"), Member { off: true, ..member("mac-mini") }];
        app.proxy().send(listed(members.clone())).unwrap();
        settled(&app);
        asked.answer(&app, &read("framework"), links_of("framework", &[(None, true), (Some("mac-mini"), false)]));
        let not_known = MachineAgentLinks {
            machine: Some("mac-mini".to_owned()),
            held: AgentLinksState::NotKnown { why: UnknownLinksReason::SwitchedOff },
        };
        asked.answer(&app, &read("mac-mini"), MachinesAnswer::AgentLinks(not_known));
        settled(&app);
        for _ in 0..3 {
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
        assert_eq!(arrows(&before), pairs(&[("framework", "This machine")]), "{before}");
        assert_eq!(arrows(&after), pairs(&[("This machine", "mac-mini"), ("framework", "This machine")]), "{after}");
        let (boxes, _) = drawn(&after);
        assert_eq!(boxes[2], ("mac-mini".to_owned(), "not known".to_owned()), "{after}");
    }

    #[test]
    fn a_link_shows_what_turning_it_confirmed_whichever_answer_comes_first() {
        let (app, _) = starting(100, 40, StartPage::Home { agent: None });
        let mut asked = Asked::new();
        in_settings(&app, &["Environments"]);
        app.proxy().send(listed(vec![member("studio")])).unwrap();
        settled(&app);
        asked.answer(&app, &read("studio"), links_of("studio", &[(None, false)]));
        settled(&app);
        app.press("r");
        // To studio's box, and its link to this machine, the one it does not have.
        for _ in 0..3 {
            app.press("down");
        }
        app.press("right");
        app.press("enter");
        app.press("enter");
        let turned = MachinesRequest::SetAgentLink { from: Some("studio".to_owned()), to: None, on: true };
        asked.answer(&app, &turned, links_of("studio", &[(None, true)]));
        settled(&app);
        asked.answer(&app, &read("studio"), links_of("studio", &[(None, false)]));
        let frame = settled(&app);

        // And the other way about, from the arrow, with r pressed while the turn is out.
        app.press("down");
        app.press("enter");
        app.press("ctrl+y");
        app.press("r");
        let turned = MachinesRequest::SetAgentLink { from: Some("studio".to_owned()), to: None, on: false };
        asked.answer(&app, &turned, links_of("studio", &[(None, false)]));
        let again = settled(&app);

        assert_eq!(arrows(&frame), pairs(&[("studio", "This machine")]), "{frame}");
        assert!(frame.contains("Agents on studio may work on this machine now."), "{frame}");
        assert_eq!(arrows(&again), pairs(&[]), "{again}");
        assert!(again.contains("Agents on studio may no longer start work on this machine"), "{again}");
    }

    #[test]
    fn a_member_this_machine_cannot_reach_is_not_shown_as_connected() {
        let (app, _) = starting(100, 40, StartPage::Home { agent: None });
        in_settings(&app, &["Environments"]);
        let hs420 = Member { kind: MachineKind::Controller, addresses: Vec::new(), ..member("hs420") };
        let nas = Member { addresses: Vec::new(), agent_link: true, ..member("nas") };
        app.proxy().send(listed(vec![hs420, member("mac-mini"), nas])).unwrap();
        let frame = settled(&app);

        // The dialog's columns alone, since the page behind it shows to its left.
        let heading = frame.lines().find(|line| line.trim() == "Machines").expect(&frame);
        let left = heading.chars().take_while(|character| *character == ' ').count();
        let dialog: Vec<String> = frame.lines().map(|line| line.chars().skip(left).collect()).collect();
        let mut blocks = vec![Vec::new()];
        for line in &dialog {
            match line.trim().is_empty() {
                true => blocks.push(Vec::new()),
                false => blocks.last_mut().unwrap().push(line.as_str()),
            }
        }
        blocks.retain(|block| !block.is_empty());
        let at = blocks.iter().position(|block| block[0].trim() == "Connected devices").expect(&frame);
        let shown_in = |block: &[&str]| {
            let names = ["mac-mini", "hs420", "nas"];
            let shows = |name: &&str| block.iter().any(|line| line.split_whitespace().any(|word| word == *name));
            names.into_iter().filter(shows).collect::<Vec<_>>()
        };
        assert_eq!(shown_in(&blocks[at]), ["mac-mini"], "{frame}");
        assert_eq!(shown_in(&blocks[at + 1]), ["hs420", "nas"], "{frame}");
        let boxes: Vec<String> = drawn(&frame).0.into_iter().map(|(name, _)| name).collect();
        assert_eq!(boxes, ["This machine", "mac-mini", "nas"], "{frame}");
    }

    #[test]
    fn how_this_machine_can_be_reached_shows_only_while_its_daemon_is_there() {
        let (app, _) = starting(100, 24, StartPage::Home { agent: None });
        in_settings(&app, &["Environments"]);
        app.proxy().send(listed(vec![member("hs420")])).unwrap();
        let said = |by| GroupUpdate::Reachability { kind: MachineKind::Both, by: Some(by), listening: Vec::new() };
        app.proxy().send(said(ReachableBy::Tailscale)).unwrap();
        let told = settled(&app);
        app.press("down");
        app.press("enter");
        let choosing = settled(&app);
        app.proxy().send(Disconnected { reason: "the daemon stopped".to_owned(), retrying: true }).unwrap();
        let lost = settled(&app);
        app.press("enter");
        let pressed = settled(&app);
        app.proxy().send(Reconnected).unwrap();
        app.proxy().send(said(ReachableBy::Code)).unwrap();
        let again = settled(&app);

        let row =
            |frame: &str| line(frame, "Can be reached by").split("Can be reached by").nth(1).unwrap().trim().to_owned();
        assert_eq!(row(&told), "Your Tailscale devices, and by code", "{told}");
        assert!(choosing.contains("○ Machines paired by code"), "{choosing}");
        assert_eq!((row(&lost), row(&pressed)), ("not yet told by the daemon".to_owned(), row(&lost)), "{pressed}");
        assert!(!pressed.contains("○ Machines paired by code"), "{pressed}");
        assert_eq!(row(&again), "Machines paired by code", "{again}");
    }
}
