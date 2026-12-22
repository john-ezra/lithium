//! The machines page every app draws, Settings > Environments: the members of this machine's group, each once with its
//! kind and availability; this machine, its kind, how the group reaches it, and the pairing codes it made; a member,
//! its connections, and its switches; and adding a machine, by one of the user's Tailscale devices or by a code. What
//! the page shows is what this machine's daemon last told, never what the page asked. What it asks goes through
//! [`Asking`], which each app implements over what it sends with, and comes back to [`MachinesPage::heard`]; what it
//! shows comes out as [`Line`]s, which each app draws.
//!
//! A machine held as `Option<String>` is a member by the daemon's name for it, or this machine where `None`. Remove from
//! the group removes the machine for every member, where T3 Code's "Remove from this device" removes it for one device
//! alone, since here every member holds the one group.
//!
//! A pairing code is a secret while it lives. The page holds the one it made only while it shows, and what is typed
//! where a code may be is never kept where it would show again.

use crate::daemons::{MachinesListed, Reachability};
use crate::data::{
    Availability, HubAction, MachineKind, Member, PairingCode, ReachableBy, ReleaseStatus, TailnetDevice, UnusedCode,
};
use crate::down;
use crate::home::{joining, pairing_title};
use crate::keys::{Hint, Key, KeyCode, Modifiers, Press};
use crate::link::{Disconnected, Outage};
use crate::pairing::{
    self, ADDRESS_FAULT, NOT_ASKED, PairingLink, answered, is_pairing_link, lasting, pairing_link, read_pairing_link,
};
use crate::palette::Tone;
use crate::response::Response;
use crate::response::machines::MachinesResponse;
use crate::revision::Revision;
use crate::settings::Fit;
use std::net::{IpAddr, SocketAddr};

/// What an app asks of the daemons for the machines page, and what it reads of them. Each is asked of this machine's
/// daemon, and heard as [`MachinesPage::heard`].
pub trait Asking {
    type Ticket: Copy + Eq;

    fn ask(&mut self, asked: Asked) -> Self::Ticket;
    /// This machine's version and release channel.
    fn release_status(&mut self) -> Self::Ticket;
    /// Startup at login of this machine, or of the member named; read where `enabled` is `None`, else set.
    fn startup(&mut self, machine: Option<String>, enabled: Option<bool>) -> Self::Ticket;
    /// Of the group and of this machine's reachability, each moving every time the daemon tells it, whether or not it
    /// differs.
    fn group_told(&mut self) -> (Revision, Revision);
    fn machines_listed(&mut self) -> Option<MachinesListed>;
    fn reachability(&mut self) -> Option<Reachability>;
}

/// What the page asks of the group, by which it reads the answer. A machine held as `Option<String>` is as above.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
    Refresh,
    Devices,
    Allow(String),
    Pair { name: String, link: PairingLink },
    PairTailnet(String),
    CreateGroup,
    TransferHub(String),
    Forget(String),
    Switch { name: String, on: bool },
    SetReachability(ReachableBy),
    SetLan(bool),
    SetKind { machine: Option<String>, kind: MachineKind },
    Revoke(u64),
}

impl Asked {
    /// The hub's command, for an app that sends it as [`HubAction`].
    pub fn hub(&self) -> Option<HubAction> {
        match self {
            Asked::CreateGroup => Some(HubAction::Create),
            Asked::TransferHub(name) => Some(HubAction::Move { name: name.clone() }),
            _ => None,
        }
    }

    /// What is said once the daemon answers that it is done.
    fn done(&self, fit: &dyn Fit) -> Option<String> {
        match self {
            Asked::Pair { name, .. } => Some(pairing::paired(&fit.one_line(name))),
            Asked::Forget(name) => Some(pairing::forgot(&fit.one_line(name))),
            Asked::Revoke(code) => Some(pairing::revoked(*code)),
            _ => None,
        }
    }
}

/// What the app does once the page has gone on from what it shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Leave {
    /// Back past the page's first view: to Settings where it was opened from there, and else away.
    Back,
    /// Settings > Updates.
    Updates,
    /// Enabling the providers of the member named.
    Providers(String),
    CopyLink,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    Here,
    /// The daemon's name for it, which no other member has there and which never changes.
    Member(String),
    Add,
}

/// By what it shows, so the cursor stays on it however the lists change around it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    CreateGroup,
    TransferHub,
    Open(Destination),
    Kind,
    Reachable,
    Startup,
    Code(u64),
    Switch(Switch),
    Tailnet,
    Lan,
    MakeLink,
    CopyLink,
    ByCode,
    /// By its first tailnet address, which is its own where its name need not be.
    Device(IpAddr),
}

/// What a click on a line puts the cursor on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    Row(Row),
    Choice(Choosing),
}

/// What is chosen among, with the choice the cursor is on. A kind is this machine's, or a member's by its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choosing {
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
pub enum Switch {
    On,
    Kind,
    Remove,
}

const REACHES: [ReachableBy; 2] = [ReachableBy::Code, ReachableBy::Tailscale];

const KINDS: [MachineKind; 3] = [MachineKind::Controller, MachineKind::Worker, MachineKind::Both];

#[derive(Clone, Debug)]
enum Prompt {
    Address,
    Code(SocketAddr),
    Name(PairingLink),
    Allowed,
    Connect(Asked),
    Tailnet(Option<Asked>),
    Lan(Option<Asked>),
    CreateGroup,
    TransferHub(String),
    TurnOff(Switch, Asked),
    /// Of this machine, or of a member by its name.
    Controller(Option<String>),
    Startup(bool),
    Revoke(u64, String),
}

impl Prompt {
    /// Whether it is a question to confirm, where the others take what is typed.
    fn confirms(&self) -> bool {
        matches!(
            self,
            Self::Connect(_)
                | Self::Tailnet(_)
                | Self::Lan(_)
                | Self::CreateGroup
                | Self::TransferHub(_)
                | Self::TurnOff(..)
                | Self::Controller(_)
                | Self::Startup(_)
                | Self::Revoke(..)
        )
    }
}

/// A question the page asks the user to confirm before it goes on: the question, what going on costs, and the word of
/// the choice that goes on, beside "Cancel", which backs out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirming {
    pub question: String,
    pub says: String,
    pub go: &'static str,
}

impl Confirming {
    /// The choices, the safe one first.
    pub fn choices(&self) -> [&'static str; 2] {
        ["Cancel", self.go]
    }
}

/// The daemon keeps what the code is for and when it runs out; the page alone holds what it reads.
struct Code {
    id: u64,
    code: PairingCode,
}

enum Startup<T> {
    Pending(T, bool),
    Known { enabled: bool, uses_linger: bool },
    Failed(String),
}

/// What the page shows, a line at a time, for the app to draw.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    /// A machine of a list: its name, in a column as wide as the widest name among the lines about it, what is said
    /// beside it, and its availability at the right. A device with no address to pair at has no mark.
    Machine {
        mark: Option<Mark>,
        chosen: bool,
        name: String,
        beside: Option<Cell>,
        right: Option<Cell>,
    },
    /// A setting of a machine: its name, in a column `width` wide, then its value and what is said of it.
    Setting {
        mark: Mark,
        chosen: bool,
        name: String,
        width: Width,
        cells: Vec<Cell>,
    },
    /// Set in under a setting, its name muted.
    Detail {
        name: String,
        value: String,
    },
    /// A row of words alone, which goes somewhere.
    Action {
        mark: Mark,
        chosen: bool,
        name: String,
    },
    /// One of the values chosen among, `in_force` where it is the one in force.
    Value {
        mark: Mark,
        chosen: bool,
        in_force: bool,
        name: String,
    },
    /// Words over what follows, with what is said at the right.
    Heading {
        cells: Vec<Cell>,
        right: Option<Cell>,
    },
    /// Said on lines of its own, which the app breaks where it must, set in by `indent` characters.
    Said {
        text: String,
        indent: u8,
        tone: Tone,
    },
    Gap,
    /// The code made here, which is kept in view with the row above it, or a pairing link that holds it. Either is
    /// a secret while the code lives: shown on the page alone, never logged, noted or kept.
    Secret {
        text: String,
        code: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub text: String,
    pub tone: Tone,
    /// Said in its place where the whole does not fit.
    pub shorter: Option<String>,
}

impl Cell {
    pub fn new(text: impl Into<String>, tone: Tone) -> Self {
        Self { text: text.into(), tone, shorter: None }
    }
}

/// How wide a setting's name is set: a machine's own settings, as wide as "Dialed by the group at", or a member's
/// switches, a little wider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Width {
    Label,
    Switch,
}

impl Width {
    /// In characters, as a terminal sets it.
    pub fn characters(self) -> usize {
        match self {
            Width::Label => "Dialed by the group at".len(),
            Width::Switch => 24,
        }
    }
}

pub struct MachinesPage<T> {
    group: Option<MachinesListed>,
    /// What the daemon keeps in memory alone, its codes and the links that stand, is then not known.
    lost: bool,
    /// Seconds since the Unix epoch, as of the last [`MachinesPage::at`].
    now: u64,
    /// All from the one message that carries them, so what is shown of this machine never disagrees.
    reachable: Option<Reachability>,
    opened: Option<Destination>,
    from_settings: bool,
    paired: Option<String>,
    release: Option<ReleaseStatus>,
    reading_release: Option<T>,
    startup: Option<Startup<T>>,
    tailnet: Option<Result<Vec<TailnetDevice>, String>>,
    /// Waits apart from `waiting`, as Tailscale may be slow to answer and nothing else on the page waits on it.
    listing: Option<T>,
    cursor: Option<Row>,
    choosing: Option<Choosing>,
    pairing: Option<Asked>,
    refused: Option<(Choosing, String)>,
    asking: Option<(Prompt, String)>,
    /// A question to confirm that the app asks apart from the page, as a dialog of its own, until it is answered.
    apart: Option<Prompt>,
    code: Option<Code>,
    /// One request goes at a time.
    waiting: Option<(T, Asked)>,
    listed_since_asked: bool,
    reached_since_asked: bool,
    /// Until the daemon tells the lists, the page shows them from before and asks nothing more, so that a key pressed
    /// again is not taken for a second request.
    settling: bool,
    said: Option<(String, bool)>,
    /// The tellings of the group and of the reachability, as the page last took them.
    told: (Revision, Revision),
}

const MOVE_KEYS: &[Hint] = &[Hint::own("esc", "back"), Hint::own("↑↓", "move")];

const PAGE_KEYS: &[Hint] = &[
    Hint::own("p", "paste link"),
    Hint::own("a", "create link"),
    Hint::own("r", "refresh"),
    Hint::own("u", "updates"),
];

impl<T: Copy + Eq> Default for MachinesPage<T> {
    fn default() -> Self {
        Self {
            group: None,
            lost: false,
            now: 0,
            reachable: None,
            opened: None,
            from_settings: false,
            paired: None,
            release: None,
            reading_release: None,
            startup: None,
            tailnet: None,
            listing: None,
            cursor: None,
            choosing: None,
            pairing: None,
            refused: None,
            asking: None,
            apart: None,
            code: None,
            waiting: None,
            listed_since_asked: false,
            reached_since_asked: false,
            settling: false,
            said: None,
            told: Default::default(),
        }
    }
}

impl<T: Copy + Eq> MachinesPage<T> {
    /// Opened from Settings, at the group's machines, or to pair, at adding a machine.
    pub fn open(&mut self, pairing: bool, asking: &mut impl Asking<Ticket = T>) {
        self.from_settings = !pairing;
        self.paired = None;
        (self.asking, self.apart, self.code, self.said, self.tailnet, self.opened) =
            (None, None, None, None, None, None);
        (self.choosing, self.refused, self.pairing) = (None, None, None);
        self.startup = None;
        self.release = None;
        if pairing {
            self.show_devices();
            self.send(Asked::Devices, asking);
        } else {
            self.cursor = self.group.as_ref().map(initial_row);
            self.send(Asked::Refresh, asking);
        }
    }

    /// Only a successful outgoing connection identifies the member the user chose to work on.
    pub fn take_paired(&mut self) -> Option<String> {
        self.paired.take()
    }

    /// Whether it was opened from Settings, which going back returns to.
    pub fn from_settings(&self) -> bool {
        self.from_settings
    }

    /// The group as this machine's daemon last listed it, once it has.
    pub fn group(&self) -> Option<&MachinesListed> {
        self.group.as_ref()
    }

    /// The page is put away: what it opened, and what it read of startup, go.
    pub fn hidden(&mut self) {
        self.opened = None;
        self.startup = None;
        self.code = None;
    }

    fn show_devices(&mut self) {
        self.opened = Some(Destination::Add);
        self.tailnet = None;
        self.cursor = Some(Row::MakeLink);
    }

    /// A question about a member goes once anything of it the view switches changes, so what is confirmed is always
    /// asked of the member as it shows.
    fn listed(&mut self, group: MachinesListed) {
        self.code.take_if(|made| !group.codes.iter().any(|code| code.id == made.id));
        let listed = |name: &str| group.members.iter().find(|member| member.name == name);
        let asked = self.asking.as_ref().map(|(prompt, _)| prompt).or(self.apart.as_ref());
        let changed = match asked {
            Some(Prompt::CreateGroup) => !group.can_create_group,
            Some(Prompt::TransferHub(name)) => {
                !listed(name).is_some_and(|member| can_transfer(&group, member))
                    || self.group.as_ref().is_some_and(|before| before.member_names != group.member_names)
            }
            _ => false,
        };
        if changed {
            (self.asking, self.apart) = (None, None);
            self.said = Some(("The group changed. Review it before trying again.".into(), true));
        }
        let asked = self.asking.as_ref().map(|(prompt, _)| prompt).or(self.apart.as_ref());
        if let (Some(Prompt::TurnOff(..) | Prompt::Startup(_)), Some(Destination::Member(name))) = (asked, &self.opened)
        {
            let unchanged = |(now, before): (&Member, &Member)| now.off == before.off;
            if !listed(name).zip(self.member(name)).is_some_and(unchanged) {
                (self.asking, self.apart) = (None, None);
                let said = format!("{name} changed meanwhile, so nothing was done: ask again of what shows now.");
                self.said = Some((said, true));
            }
        }
        if let Some(Destination::Member(name)) = &self.opened
            && listed(name).is_none()
        {
            self.back();
        }
        self.choosing.take_if(|choosing| matches!(choosing, Choosing::Kind(Some(name), _) if listed(name).is_none()));
        self.keeping_cursor(|page| {
            if page.group.is_none() {
                page.cursor = Some(initial_row(&group));
            }
            (page.group, page.lost) = (Some(group), false);
        });
        (self.listed_since_asked, self.settling) = (true, false);
    }

    fn send(&mut self, asked: Asked, asking: &mut impl Asking<Ticket = T>) {
        if self.opened == Some(Destination::Add)
            && (asked == Asked::Refresh || asked == Asked::Devices && self.tailnet.is_none())
        {
            self.reading_release = Some(asking.release_status());
        }
        let ticket = asking.ask(asked.clone());
        match asked {
            Asked::Refresh | Asked::Devices => self.listing = Some(ticket),
            asked => self.waiting = Some((ticket, asked)),
        }
    }

    fn reached(&mut self, reachable: Reachability) {
        self.keeping_cursor(|page| page.reachable = Some(reachable));
        (self.reached_since_asked, self.settling) = (true, false);
    }

    /// This machine's daemon went: what it keeps in memory alone is no longer known, and what was asked of it is
    /// asked again once it is back.
    pub fn daemon_lost(&mut self) {
        self.code = None;
        self.tailnet = None;
        self.listing = None;
        self.release = None;
        self.reading_release = None;
        self.startup = None;
        self.pairing = None;
        (self.reachable, self.choosing, self.refused, self.apart) = (None, None, None, None);
        self.keeping_cursor(|page| page.lost = true);
        self.asking.take_if(|(asking, _)| asking.confirms());
        if self.waiting.take().is_some() || self.settling {
            self.said = Some(("The daemon was lost before it answered: ask again once it is back.".to_owned(), true));
        }
        self.settling = false;
    }

    fn keeping_cursor(&mut self, change: impl FnOnce(&mut Self)) {
        let at = self.cursor.as_ref().and_then(|cursor| self.rows_in_order().iter().position(|row| row == cursor));
        change(self);
        let rows = self.rows_in_order();
        if !self.cursor.as_ref().is_some_and(|cursor| rows.contains(cursor)) {
            self.cursor = at.and_then(|at| rows.get(at.min(rows.len().saturating_sub(1)))).or(rows.first()).cloned();
        }
    }

    /// What the daemon answered under a ticket, or `None` where the answer was lost. Says whether the ticket was the
    /// page's.
    pub fn heard(
        &mut self,
        ticket: T,
        answer: Option<Response>,
        asking: &mut impl Asking<Ticket = T>,
        fit: &dyn Fit,
    ) -> bool {
        if self.reading_release.take_if(|pending| *pending == ticket).is_some() {
            self.release = match answer {
                Some(Response::Machines(MachinesResponse::Release(status))) => Some(status),
                _ => None,
            };
            return true;
        }
        if matches!(self.startup, Some(Startup::Pending(pending, _)) if pending == ticket) {
            let result = match answer {
                Some(response) => answered(response),
                None => Err("No reply. Refresh to check startup at login.".into()),
            };
            self.startup = Some(match result {
                Ok(MachinesResponse::Startup { enabled, uses_linger, .. }) => Startup::Known { enabled, uses_linger },
                Ok(_) => Startup::Failed(NOT_ASKED.into()),
                Err(reason) => Startup::Failed(reason),
            });
            return true;
        }
        let ours =
            self.listing == Some(ticket) || self.waiting.as_ref().is_some_and(|(waits_on, _)| *waits_on == ticket);
        if let Some(response) = answer {
            self.answered(ticket, response, asking, fit);
        }
        ours
    }

    fn answered(&mut self, ticket: T, response: Response, asking: &mut impl Asking<Ticket = T>, fit: &dyn Fit) {
        let answer = answered(response);
        if self.listing.take_if(|waits_on| *waits_on == ticket).is_some() {
            let listed = match answer {
                Ok(MachinesResponse::Tailnet(mut devices)) => {
                    devices.retain(|device| device.member.is_none());
                    devices.sort_by_key(|device| !device.online);
                    Ok(devices)
                }
                Err(reason) => Err(reason),
                Ok(_) => Err(NOT_ASKED.to_owned()),
            };
            let initial = self.tailnet.is_none() && self.cursor == Some(Row::MakeLink) && self.asking.is_none();
            self.keeping_cursor(|page| {
                page.tailnet = Some(listed);
                if initial && page.opened == Some(Destination::Add) {
                    page.cursor = page.rows_in_order().into_iter().next();
                }
            });
            return;
        }
        let Some((_, asked)) = self.waiting.take_if(|(waits_on, _)| *waits_on == ticket) else { return };
        if matches!(asked, Asked::SetReachability(_) | Asked::SetLan(_)) {
            let pairing = self.pairing.take();
            let reason = match answer {
                Ok(MachinesResponse::Reachability { listening, .. }) => {
                    if listening.is_empty() && !matches!(asked, Asked::SetLan(false)) {
                        self.said = Some(("No listening address yet. Check your network and that port 7300 is available, then refresh.".into(), true));
                    } else if let Some(pairing) = pairing {
                        self.ask(pairing, asking);
                    } else {
                        self.settling = !self.reached_since_asked;
                        self.said = match asked {
                            Asked::SetLan(true) => {
                                Some(("Local network enabled. Create or paste a pairing link.".into(), false))
                            }
                            Asked::SetLan(false) => Some(("Local network disabled.".into(), false)),
                            _ if self.choosing.is_none() => {
                                Some(("On your other machine, select this device in Lithium.".into(), false))
                            }
                            _ => None,
                        };
                    }
                    return;
                }
                Err(reason) => shown_reason(fit, &reason),
                Ok(_) => NOT_ASKED.to_owned(),
            };
            if let (Asked::SetReachability(by), Some(_)) = (asked, &self.choosing) {
                self.refused = Some((Choosing::Reach(by), reason));
            } else {
                self.said = Some((format!("Cannot change how this machine can be reached: {reason}"), true));
            }
            return;
        }
        if let Asked::SetKind { machine, kind } = asked {
            let set = match answer {
                Ok(MachinesResponse::Kind { machine: of, kind: now }) if of == machine => {
                    let name = machine.as_deref().map(|name| fit.one_line(name));
                    pairing::kind_set(name.as_deref(), kind, now)
                }
                Err(reason) => Err(shown_reason(fit, &reason)),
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
        let paired = match (&asked, &answer) {
            (Asked::Pair { name, .. }, Ok(MachinesResponse::Done))
            | (Asked::PairTailnet(_), Ok(MachinesResponse::Paired { name, .. })) => Some(name),
            _ => None,
        };
        if let Some(name) = paired {
            self.paired = Some(name.clone());
            self.back();
            self.cursor = Some(Row::Open(Destination::Member(name.clone())));
        }
        let failed = |doing: &str, reason: &str| (format!("Cannot {doing}: {}", shown_reason(fit, reason)), true);
        let doing = match &asked {
            Asked::CreateGroup => "create a group",
            Asked::TransferHub(_) => "transfer the hub",
            Asked::Allow(_) => "create a link",
            Asked::Pair { .. } | Asked::PairTailnet(_) => "pair",
            Asked::Switch { on: true, .. } => "switch it on",
            Asked::Switch { on: false, .. } => "switch it off",
            Asked::Revoke(_) => "revoke the code",
            _ => "remove it from the group",
        };
        let changed = !matches!(asked, Asked::Allow(_));
        self.said = match (asked, answer) {
            (_, Err(reason)) => Some(failed(doing, &reason)),
            (Asked::CreateGroup | Asked::TransferHub(_), Ok(MachinesResponse::Hub(summary))) => {
                self.settling = !self.listed_since_asked;
                if matches!(self.opened, Some(Destination::Member(_))) {
                    self.back();
                }
                Some((fit.one_line(&summary), false))
            }
            (Asked::Allow(_), Ok(MachinesResponse::Code { id, code, .. })) => {
                self.code = Some(Code { id, code });
                self.opened = Some(Destination::Here);
                self.cursor = Some(Row::CopyLink);
                None
            }
            (Asked::Switch { name, on }, Ok(MachinesResponse::Switched { told, not_told })) => {
                self.startup = None;
                self.settling = !self.listed_since_asked;
                Some((pairing::switched(&fit.one_line(&name), on, told, not_told), false))
            }
            (asked, Ok(MachinesResponse::Done)) => {
                self.settling = changed && !self.listed_since_asked;
                asked.done(fit).map(|said| (said, false))
            }
            (Asked::PairTailnet(_), Ok(MachinesResponse::Paired { name, .. })) => {
                self.settling = !self.listed_since_asked;
                Some((pairing::paired(&fit.one_line(&name)), false))
            }
            _ => Some(failed(doing, NOT_ASKED)),
        };
    }

    /// The time moves on, `now` in seconds since the Unix epoch: codes run out.
    pub fn at(&mut self, now: u64) {
        // A code can arrive before its listing. Keep the cursor on it until the listing catches up.
        if self.unused().any(|code| code.expires <= now) {
            self.keeping_cursor(|page| page.now = now);
        } else {
            self.now = now;
        }
        if let Some(group) = &self.group {
            self.code.take_if(|made| group.codes.iter().any(|code| code.id == made.id && code.expires <= now));
        }
        if let Some((Prompt::Revoke(id, _), _)) = &self.asking
            && !self.unused().any(|code| code.id == *id)
        {
            self.asking = None;
        }
    }

    /// Whether a code made here is still good, which the page counts down.
    pub fn counts_down(&self) -> bool {
        self.unused().next().is_some()
    }

    fn unused(&self) -> impl Iterator<Item = &UnusedCode> {
        self.group.iter().flat_map(|group| &group.codes).filter(|code| !self.lost && code.expires > self.now)
    }

    fn invitation(&self) -> Option<(&UnusedCode, &PairingCode)> {
        let code = self.code.as_ref()?;
        let listed = self.unused().find(|listed| listed.id == code.id)?;
        Some((listed, &code.code))
    }

    pub fn copy_link(&mut self, copy: impl FnOnce(&str) -> bool) {
        let Some((_, code)) = self.invitation() else { return };
        let Some(here) = &self.reachable else { return };
        if here.listening.is_empty() {
            self.said = Some(("No address to share. Check the network and refresh.".into(), true));
        } else if copy(&pairing_link(&here.listening, code)) {
            self.said = Some(("Pairing link copied. Paste it on your other machine.".into(), false));
        } else {
            self.said = Some(("Clipboard unavailable. Use the address and code instead.".into(), true));
        }
    }

    fn busy(&self) -> bool {
        self.waiting.is_some() || self.settling
    }

    /// The group or the reachability was told again: each telling is taken, open or not, whether or not it differs,
    /// as what was asked waits for the telling after it. Says whether either was.
    pub fn follow(&mut self, asking: &mut impl Asking<Ticket = T>) -> bool {
        let told = asking.group_told();
        let (listed, reached) = (told.0 != self.told.0, told.1 != self.told.1);
        self.told = told;
        if listed && let Some(group) = asking.machines_listed() {
            self.listed(group);
            if self.opened == Some(Destination::Add) {
                // Only the daemon can match devices, including members that have no listening address.
                self.send(Asked::Devices, asking);
            }
        }
        if reached && let Some(reachable) = asking.reachability() {
            self.reached(reachable);
        }
        if !self.lost && self.startup.is_none() {
            self.request_startup(None, asking);
        }
        listed || reached
    }

    /// A key, as the page takes it. A key held down is pressed once, but for the arrows. While the page asks to
    /// confirm, the app takes the keys of its choices and answers with [`MachinesPage::confirmed`].
    pub fn key(&mut self, press: &Press, asking: &mut impl Asking<Ticket = T>) -> Option<Leave> {
        if !press.repeat {
            self.said = None;
        }
        if let Some((prompt, _)) = &self.asking {
            if prompt.confirms() {
                return None;
            }
            self.typed(press, asking);
            return None;
        }
        if self.choosing.is_some() {
            self.choice_key(press, asking);
            return None;
        }
        let rows = self.rows_in_order();
        let at = self.cursor.as_ref().and_then(|cursor| rows.iter().position(|row| row == cursor)).unwrap_or(0);
        match () {
            () if press.matches("escape") => return self.back(),
            () if press.matches("up") => self.cursor = rows.get(at.saturating_sub(1)).cloned(),
            () if press.matches("down") => self.cursor = rows.get((at + 1).min(rows.len().saturating_sub(1))).cloned(),
            () if press.repeat => {}
            () if press.matches("r") => {
                if !matches!(self.startup, Some(Startup::Pending(..))) {
                    self.startup = None;
                }
                self.send(Asked::Refresh, asking);
            }
            () if self.busy() => {}
            () if press.matches("u") => return Some(Leave::Updates),
            () if press.matches("e")
                && let Some(member) = self.provider_host() =>
            {
                return Some(Leave::Providers(member.name.clone()));
            }
            () if press.matches("p") || press.matches("a") => {
                if matches!(self.opened, Some(Destination::Member(_))) {
                    self.back();
                }
                if self.tailnet.is_none() && self.listing.is_none() {
                    self.send(Asked::Devices, asking);
                }
                let prompt = if press.matches("p") { Prompt::Address } else { Prompt::Allowed };
                self.asking = Some((prompt, String::new()));
            }
            () if press.matches("enter") => return self.enter(asking),
            () => {}
        }
        None
    }

    fn enter(&mut self, asking: &mut impl Asking<Ticket = T>) -> Option<Leave> {
        match self.cursor.clone() {
            Some(Row::CreateGroup) if !self.lost && self.group.as_ref()?.can_create_group => {
                if self.reachable.as_ref()?.listening.is_empty() {
                    self.opened = Some(Destination::Here);
                    self.cursor = Some(Row::Reachable);
                    let reason = "A hub must accept connections. Choose how this machine can be reached, then go back to create the group.";
                    self.said = Some((reason.into(), false));
                } else {
                    self.confirm(Prompt::CreateGroup);
                }
            }
            Some(Row::TransferHub) => {
                let name = self.transfer_target()?.name.clone();
                self.confirm(Prompt::TransferHub(name));
            }
            Some(Row::Kind) if let Some(reachable) = &self.reachable => {
                (self.choosing, self.refused) = (Some(Choosing::Kind(None, reachable.kind)), None);
            }
            Some(Row::Reachable) if let Some(reachable) = &self.reachable => {
                let on = reachable.by.unwrap_or(ReachableBy::Tailscale);
                (self.choosing, self.refused) = (Some(Choosing::Reach(on)), None);
            }
            Some(Row::Code(id)) => {
                let name = self.unused().find(|code| code.id == id).map(|code| code.name.clone());
                if let Some(name) = name {
                    self.confirm(Prompt::Revoke(id, name));
                }
            }
            Some(Row::Startup) => match self.startup {
                Some(Startup::Known { enabled, uses_linger }) => {
                    // Older Linux daemons can still change startup for the whole account.
                    if (enabled && self.shown_member().is_some()) || (!enabled && uses_linger) {
                        self.confirm(Prompt::Startup(!enabled));
                    } else {
                        self.request_startup(Some(!enabled), asking);
                    }
                }
                Some(Startup::Failed(_)) => self.startup = None,
                _ => {}
            },
            Some(Row::Switch(switch)) => self.turn(switch, asking),
            Some(Row::Open(Destination::Add)) => {
                self.show_devices();
                self.send(Asked::Devices, asking);
            }
            Some(Row::Open(destination)) => {
                self.opened = Some(destination);
                self.cursor = self.rows_in_order().into_iter().next();
            }
            Some(Row::Tailnet) => self.confirm(Prompt::Tailnet(None)),
            Some(Row::Lan) => match self.reachable.as_ref()?.lan? {
                true => self.ask(Asked::SetLan(false), asking),
                false => self.confirm(Prompt::Lan(None)),
            },
            Some(Row::CopyLink) => return Some(Leave::CopyLink),
            Some(Row::MakeLink) => self.asking = Some((Prompt::Allowed, String::new())),
            Some(Row::ByCode) => self.asking = Some((Prompt::Address, String::new())),
            Some(Row::Device(address)) => self.pair(Asked::PairTailnet(address.to_string()), asking),
            _ => {}
        }
        None
    }

    /// A click on the line marked: the cursor goes there, and the app goes on as Enter would. Says whether it took
    /// it, which it does not while the page asks for something, which Enter would answer.
    pub fn point(&mut self, mark: &Mark) -> bool {
        if self.asking.is_some() {
            return false;
        }
        match mark.clone() {
            Mark::Row(row) => self.cursor = Some(row),
            Mark::Choice(on) => self.choosing = Some(on),
        }
        true
    }

    /// Text pasted where the page asks for words, on one line.
    pub fn paste(&mut self, text: &str) {
        if self.opened == Some(Destination::Add) && self.asking.is_none() && !self.busy() && is_pairing_link(text) {
            self.asking = Some((Prompt::Address, String::new()));
        }
        if let Some((asking, typed)) = &mut self.asking
            && !asking.confirms()
        {
            if is_pairing_link(text) && !matches!(asking, Prompt::Address) {
                self.said = Some(("Paste the link in the pairing link field.".into(), true));
                return;
            }
            typed.extend(text.chars().filter(|char| !matches!(char, '\n' | '\r')));
        }
    }

    /// The member whose providers [`Leave::Providers`] asked to enable is not connected to.
    pub fn not_reached(&mut self) {
        self.said = Some(("Waiting for a connection to this machine. Try again once connected.".into(), true));
    }

    /// Whether the page holds something typed, which a key that leaves would lose.
    pub fn has_input(&self) -> bool {
        self.asking.as_ref().is_some_and(|(prompt, typed)| !prompt.confirms() && !typed.is_empty())
    }

    fn marked(&self) -> Option<Mark> {
        self.choosing.clone().map(Mark::Choice).or_else(|| self.cursor.clone().map(Mark::Row))
    }

    fn back(&mut self) -> Option<Leave> {
        let Some(destination) = self.opened.take() else { return Some(Leave::Back) };
        self.startup = None;
        self.asking = None;
        self.cursor = Some(Row::Open(destination));
        None
    }

    fn choice_key(&mut self, press: &Press, asking: &mut impl Asking<Ticket = T>) {
        let Some(on) = self.choosing.clone() else { return };
        let among = on.among();
        let at = among.iter().position(|each| *each == on).unwrap_or(0);
        match () {
            () if press.matches("escape") => (self.choosing, self.refused, self.pairing) = (None, None, None),
            () if press.matches("up") => self.choosing = among.get(at.saturating_sub(1)).cloned(),
            () if press.matches("down") => self.choosing = among.get((at + 1).min(among.len() - 1)).cloned(),
            () if press.repeat || self.busy() => {}
            () if press.matches("enter") => self.choose(on, asking),
            () => {}
        }
    }

    /// What is in force of what `choosing` chooses among; `None` where nothing is, or it is not known.
    fn chosen_now(&self, choosing: &Choosing) -> Option<Choosing> {
        match choosing {
            Choosing::Reach(_) => self.reachable.as_ref()?.by.map(Choosing::Reach),
            Choosing::Kind(None, _) => {
                let here = self.reachable.as_ref()?;
                (!here.needs_kind).then_some(Choosing::Kind(None, here.kind))
            }
            Choosing::Kind(Some(name), _) => Some(Choosing::Kind(Some(name.clone()), self.member(name)?.kind)),
        }
    }

    fn choose(&mut self, on: Choosing, asking: &mut impl Asking<Ticket = T>) {
        if self.reachable.is_none() || self.chosen_now(&on).as_ref() == Some(&on) {
            return;
        }
        match on {
            Choosing::Reach(by) => self.ask(Asked::SetReachability(by), asking),
            Choosing::Kind(machine, MachineKind::Controller)
                if machine.is_some() || self.group.as_ref().is_some_and(|group| !group.members.is_empty()) =>
            {
                self.confirm(Prompt::Controller(machine));
            }
            Choosing::Kind(machine, kind) => self.ask(Asked::SetKind { machine, kind }, asking),
        }
    }

    fn turn(&mut self, switch: Switch, asking: &mut impl Asking<Ticket = T>) {
        let Some(member) = self.shown_member() else { return };
        let name = member.name.clone();
        let request = match switch {
            Switch::On => Asked::Switch { name, on: member.off },
            Switch::Kind => {
                match member.can_be_dialed() {
                    true => (self.choosing, self.refused) = (Some(Choosing::Kind(Some(name), member.kind)), None),
                    false => self.said = Some((kind_set_there(&name), false)),
                }
                return;
            }
            Switch::Remove => Asked::Forget(name),
        };
        if is_on(member, switch) {
            self.confirm(Prompt::TurnOff(switch, request));
            return;
        }
        self.ask(request, asking);
    }

    fn confirm(&mut self, prompt: Prompt) {
        self.asking = Some((prompt, String::new()));
    }

    /// The question the page asks to confirm, while it asks it, with the names in it as `fit` shows them.
    pub fn confirming(&self, fit: &dyn Fit) -> Option<Confirming> {
        let (prompt, _) = self.asking.as_ref().filter(|(prompt, _)| prompt.confirms())?;
        self.confirmation(prompt, fit)
    }

    /// The app asks the question to confirm apart from the page, as a dialog of its own: the page no longer asks it,
    /// and [`MachinesPage::confirmed`] answers it, unless the group changes first.
    pub fn ask_apart(&mut self) {
        if let Some((prompt, _)) = self.asking.take_if(|(prompt, _)| prompt.confirms()) {
            self.apart = Some(prompt);
        }
    }

    /// The user answered the question to confirm: `go` where they went on, and else backed out.
    pub fn confirmed(&mut self, go: bool, asking: &mut impl Asking<Ticket = T>) {
        let prompt = match self.asking.take_if(|(prompt, _)| prompt.confirms()) {
            Some((prompt, _)) => Some(prompt),
            None => self.apart.take(),
        };
        let Some(prompt) = prompt.filter(|_| go) else { return };
        let confirmed = match prompt {
            Prompt::Connect(pairing) => pairing,
            Prompt::Lan(pairing) => {
                self.pairing = pairing;
                Asked::SetLan(true)
            }
            Prompt::Tailnet(pairing) => {
                self.pairing = pairing;
                Asked::SetReachability(ReachableBy::Tailscale)
            }
            Prompt::CreateGroup => Asked::CreateGroup,
            Prompt::TransferHub(name) => Asked::TransferHub(name),
            Prompt::Startup(on) => return self.request_startup(Some(on), asking),
            Prompt::TurnOff(_, off) => off,
            Prompt::Controller(machine) => Asked::SetKind { machine, kind: MachineKind::Controller },
            Prompt::Revoke(id, _) => Asked::Revoke(id),
            Prompt::Address | Prompt::Code(_) | Prompt::Name(..) | Prompt::Allowed => return,
        };
        self.ask(confirmed, asking);
    }

    fn confirmation(&self, prompt: &Prompt, fit: &dyn Fit) -> Option<Confirming> {
        let peer = |pairing: &Asked| match pairing {
            Asked::Pair { name, .. } => Some(fit.one_line(name)),
            Asked::PairTailnet(device) => {
                let name = self
                    .tailnet
                    .as_ref()?
                    .as_ref()
                    .ok()?
                    .iter()
                    .find(|other| other.addresses.first().is_some_and(|ip| ip.to_string() == *device))
                    .map_or(device, |other| &other.name);
                Some(fit.one_line(name))
            }
            _ => None,
        };
        let (question, says, go) = match prompt {
            Prompt::Lan(pairing) => (
                pairing.as_ref().and_then(peer).map_or_else(
                    || "Connect over local network?".to_owned(),
                    |name| format!("Connect to {name} over the local network?"),
                ),
                "Lithium will keep listening on local networks, even after restart. Connect only your own machines: each can use the others' files, terminals and signed-in agents.".into(),
                "Enable local network",
            ),
            Prompt::Tailnet(pairing) => (
                pairing.as_ref().and_then(peer).map_or_else(
                    || "Allow your Tailscale devices?".to_owned(),
                    |name| format!("Connect to {name} and allow your Tailscale devices?"),
                ),
                "Lithium will keep listening on Tailscale. Devices signed in as you can pair without a code and access files and terminals.".into(),
                "Allow",
            ),
            Prompt::Connect(pairing) => (
                format!("Connect to {}?", peer(pairing)?),
                "Connect only your own machines. Each can use the others' conversations, files, terminals and signed-in agents.".into(),
                "Connect",
            ),
            Prompt::CreateGroup => (
                "Create a group with this machine as its hub?".to_owned(),
                "It will manage membership, shared settings and projects.".to_owned(),
                "Create group",
            ),
            Prompt::TransferHub(name) => {
                let name = fit.one_line(name);
                (
                    format!("Transfer the hub to {name}?"),
                    format!(
                        "Changes to membership, shared settings and projects pause until {name} takes over. Threads \
                         stay on their current machines."
                    ),
                    "Transfer hub",
                )
            }
            Prompt::Startup(on) => {
                let name =
                    self.shown_member().map_or_else(|| "this machine".into(), |member| fit.one_line(&member.name));
                match on {
                    true => (
                        format!("Start Lithium's background server at login on {name}?"),
                        "Enabling startup also lets all services for this account run after logout.".to_owned(),
                        "Enable startup",
                    ),
                    false => (
                        format!("Turn off server startup at login on {name}?"),
                        format!("After a reboot, open Lithium on {name} before reconnecting."),
                        "Disable startup",
                    ),
                }
            }
            Prompt::Controller(machine) => {
                let name = machine.as_ref().map_or_else(|| "this machine".into(), |name| fit.one_line(name));
                (
                    format!("Make {name} a controller?"),
                    "Its projects become inactive and queued turns wait until it can run work again. Active turns \
                     can finish."
                        .to_owned(),
                    "Make controller",
                )
            }
            Prompt::Revoke(id, name) => (
                format!("Revoke code {id} for {}?", fit.one_line(name)),
                "No machine can pair with it then.".to_owned(),
                "Revoke",
            ),
            Prompt::TurnOff(switch, _) => {
                let shown = self.shown_member();
                let name = fit.one_line(shown.map_or("", |member| &member.name));
                match switch {
                    Switch::On => (
                        format!("Switch off {name}?"),
                        "Tasks delegated there from this machine are told to stop, and its threads no longer show \
                         here."
                            .to_owned(),
                        "Switch off",
                    ),
                    Switch::Kind => return None,
                    Switch::Remove => {
                        let removes = "It is removed for every machine in the group, each link to it ends, and it \
                                       keeps a group of itself alone.";
                        let says = match shown.is_some_and(|member| is_on(member, Switch::On)) {
                            true => format!("{removes} Switch it off instead to keep it."),
                            false => removes.to_owned(),
                        };
                        (format!("Remove {name} from the group?"), says, "Remove")
                    }
                }
            }
            Prompt::Address | Prompt::Code(_) | Prompt::Name(..) | Prompt::Allowed => return None,
        };
        Some(Confirming { question, says, go })
    }

    fn typed(&mut self, press: &Press, asking: &mut impl Asking<Ticket = T>) {
        let Some((_, typed)) = self.asking.as_mut() else { return };
        let key = Key::new(press.code, press.modifiers);
        match press.code {
            KeyCode::Escape => self.asking = None,
            KeyCode::Backspace => drop(typed.pop()),
            _ if press.matches("ctrl+u") => typed.clear(),
            KeyCode::Char(char) if key.modifiers() == Modifiers::NONE => typed.push(char),
            KeyCode::Enter if !press.repeat => self.answer(asking),
            _ => {}
        }
    }

    /// What was typed answers what the page asks: the next question, or what it asks of the daemon.
    fn answer(&mut self, asking: &mut impl Asking<Ticket = T>) {
        let Some((prompt, typed)) = self.asking.take() else { return };
        let typed = typed.trim();
        let next = match prompt.clone() {
            Prompt::Address if is_pairing_link(typed) => read_pairing_link(typed).map(Prompt::Name),
            Prompt::Address => typed.parse().map(Prompt::Code).map_err(|_| ADDRESS_FAULT.to_owned()),
            Prompt::Code(address) => PairingCode::read(typed)
                .map(|code| Prompt::Name(PairingLink { address, alternates: vec![], code }))
                .map_err(str::to_owned),
            Prompt::Name(link) => {
                let name = self.other_name(typed, 1);
                return self.pair(Asked::Pair { name, link }, asking);
            }
            Prompt::Allowed => return self.pair(Asked::Allow(self.other_name(typed, 2)), asking),
            Prompt::Connect(_)
            | Prompt::Tailnet(_)
            | Prompt::Lan(_)
            | Prompt::CreateGroup
            | Prompt::TransferHub(_)
            | Prompt::TurnOff(..)
            | Prompt::Controller(_)
            | Prompt::Startup(_)
            | Prompt::Revoke(..) => return,
        };
        match next {
            Ok(next) => self.asking = Some((next, String::new())),
            Err(why) => {
                self.said = Some((format!("Cannot pair: {why}."), true));
                // What was typed is not kept where it may hold a code, which it would show again.
                let kept = if matches!(prompt, Prompt::Address) && !is_pairing_link(typed) { typed } else { "" };
                self.asking = Some((prompt, kept.to_owned()));
            }
        }
    }

    fn other_name(&self, typed: &str, first: usize) -> String {
        if !typed.is_empty() {
            return typed.to_owned();
        }
        let mut number = first;
        loop {
            let name = format!("Computer {number}");
            let taken = self.group.as_ref().is_some_and(|group| {
                group.local_name.as_ref() == Some(&name) || group.codes.iter().any(|code| code.name == name)
            });
            if !taken && self.member(&name).is_none() {
                return name;
            }
            number += 1;
        }
    }

    fn pair(&mut self, asked: Asked, asking: &mut impl Asking<Ticket = T>) {
        let Some(here) = &self.reachable else { return };
        let tailscale = matches!(asked, Asked::PairTailnet(_)) || matches!(self.tailnet, Some(Ok(_)));
        let local_link = matches!(&asked, Asked::Pair { link, .. } if matches!(link.address.ip(), IpAddr::V4(ip) if ip.is_private() || ip.is_link_local()));
        if here.lan == Some(false) && (local_link || here.listening.is_empty() && !tailscale) {
            self.confirm(Prompt::Lan(Some(asked)));
        } else if here.by.is_none() && tailscale {
            self.confirm(Prompt::Tailnet(Some(asked)));
        } else if here.needs_kind && here.lan.is_none() {
            self.said = Some((
                "Update this machine’s Lithium daemon to connect over a local network, or start Tailscale.".into(),
                true,
            ));
        } else if matches!(asked, Asked::Allow(_)) {
            self.ask(asked, asking);
        } else {
            self.confirm(Prompt::Connect(asked));
        }
    }

    fn offer_tailnet(&self) -> bool {
        matches!(self.tailnet, Some(Ok(_)))
            && self.reachable.as_ref().is_some_and(|here| here.by != Some(ReachableBy::Tailscale))
    }

    fn ask(&mut self, asked: Asked, asking: &mut impl Asking<Ticket = T>) {
        (self.listed_since_asked, self.reached_since_asked, self.refused) = (false, false, None);
        self.send(asked, asking);
    }

    fn member(&self, name: &str) -> Option<&Member> {
        self.group.as_ref()?.members.iter().find(|member| member.name == name)
    }

    fn provider_host(&self) -> Option<&Member> {
        let member = match &self.cursor {
            Some(Row::Open(Destination::Member(name))) => self.member(name)?,
            _ => self.shown_member()?,
        };
        (!member.off && member.can_be_dialed() && member.kind != MachineKind::Controller).then_some(member)
    }

    fn shown_member(&self) -> Option<&Member> {
        let Destination::Member(name) = self.opened.as_ref()? else { return None };
        self.member(name)
    }

    fn transfer_target(&self) -> Option<&Member> {
        let member = self.shown_member()?;
        (!self.lost && can_transfer(self.group.as_ref()?, member)).then_some(member)
    }

    fn member_rows(&self) -> Vec<Row> {
        let mut rows = vec![Row::Switch(Switch::On), Row::Switch(Switch::Kind), Row::Startup];
        if self.transfer_target().is_some() {
            rows.push(Row::TransferHub);
        }
        rows.push(Row::Switch(Switch::Remove));
        rows
    }

    fn rows_in_order(&self) -> Vec<Row> {
        let Some(group) = &self.group else { return Vec::new() };
        match &self.opened {
            None => {
                let members = group.members.iter().map(|member| Destination::Member(member.name.clone()));
                [Destination::Here]
                    .into_iter()
                    .chain(members)
                    .chain([Destination::Add])
                    .map(Row::Open)
                    .chain((group.can_create_group && !self.lost).then_some(Row::CreateGroup))
                    .collect()
            }
            Some(Destination::Here) => {
                let mut rows = Vec::new();
                if self.invitation().is_some() {
                    rows.push(Row::CopyLink);
                }
                rows.extend(self.unused().map(|code| Row::Code(code.id)));
                rows.extend([Row::Kind, Row::Reachable]);
                if self.reachable.as_ref().is_some_and(|here| here.lan.is_some()) {
                    rows.push(Row::Lan);
                }
                rows.push(Row::Startup);
                rows
            }
            Some(Destination::Member(_)) => self.member_rows(),
            Some(Destination::Add) => {
                let devices = self
                    .tailnet
                    .iter()
                    .filter_map(|available| available.as_ref().ok())
                    .flatten()
                    .filter_map(|device| device.addresses.first().copied().map(Row::Device));
                let lan = self.reachable.as_ref().is_some_and(|here| here.lan == Some(false));
                self.offer_tailnet()
                    .then_some(Row::Tailnet)
                    .into_iter()
                    .chain(devices)
                    .chain([Row::MakeLink, Row::ByCode])
                    .chain(lan.then_some(Row::Lan))
                    .collect()
            }
        }
    }

    /// The keys the page names now, but while it asks to confirm, when the app names the keys of its choices.
    pub fn hints(&self) -> Vec<Hint> {
        if let Some((asking, _)) = &self.asking {
            let enter = match asking {
                Prompt::Name(..) => "pair",
                Prompt::Allowed => "create link",
                _ => "next",
            };
            return vec![Hint::own("enter", enter), Hint::own("esc", "cancel"), Hint::own("ctrl+u", "clear")];
        }
        let mut keys = Vec::new();
        if let Some(on) = &self.choosing {
            if !self.busy() && self.reachable.is_some() && self.chosen_now(on).as_ref() != Some(on) {
                keys.push(Hint::own("enter", "set"));
            }
            keys.extend(MOVE_KEYS.iter().cloned());
            return keys;
        }
        if !self.busy() && self.group.is_some() {
            let action = match &self.cursor {
                Some(Row::CreateGroup) => Some("create group"),
                Some(Row::TransferHub) => Some("transfer hub"),
                Some(Row::Switch(Switch::Remove)) => Some("remove"),
                Some(Row::Switch(Switch::Kind)) => {
                    self.shown_member().is_some_and(Member::can_be_dialed).then_some("choose")
                }
                Some(Row::Switch(Switch::On)) => {
                    Some(if self.shown_member().is_some_and(|member| member.off) { "switch on" } else { "switch off" })
                }
                Some(Row::Kind) => self.reachable.as_ref().map(|_| "choose"),
                Some(Row::Reachable) => self.reachable.as_ref().map(|_| "choose"),
                Some(Row::Startup) => match self.startup {
                    Some(Startup::Known { enabled, .. }) => Some(if enabled { "turn off" } else { "turn on" }),
                    Some(Startup::Failed(_)) => Some("retry"),
                    _ => None,
                },
                Some(Row::Tailnet) => Some("allow"),
                Some(Row::Lan) => {
                    self.reachable.as_ref().and_then(|here| here.lan).map(|on| if on { "turn off" } else { "enable" })
                }
                Some(Row::CopyLink) => Some("copy link"),
                Some(Row::MakeLink) => Some("create link"),
                Some(Row::Code(_)) => Some("revoke"),
                Some(Row::Open(_)) => Some("open"),
                Some(Row::Device(_) | Row::ByCode) => Some("pair"),
                None => None,
            };
            keys.extend(action.map(|action| Hint::own("enter", action)));
            if self.provider_host().is_some() {
                keys.push(Hint::own("e", "enable providers"));
            }
            keys.extend(PAGE_KEYS.iter().cloned());
        }
        keys.extend(MOVE_KEYS.iter().cloned());
        keys
    }

    /// What the page asks to be typed, and what has been, while it asks: the question and the answer so far.
    pub fn prompt(&self, fit: &dyn Fit) -> Option<(String, String)> {
        let (asking, typed) = self.asking.as_ref().filter(|(prompt, _)| !prompt.confirms())?;
        let question = match asking {
            Prompt::Address => "Paste a link or type an IP:port: ".to_owned(),
            Prompt::Code(address) => format!("Pairing code from {address}: "),
            Prompt::Name(_) => format!("Name for the other machine [{}]: ", self.other_name("", 1)),
            Prompt::Allowed => format!("Name for the other machine [{}]: ", self.other_name("", 2)),
            _ => return None,
        };
        let shown = if is_pairing_link(typed) {
            "Link pasted".to_owned()
        } else if matches!(asking, Prompt::Code(_)) {
            "•".repeat(typed.chars().count().min(32))
        } else {
            fit.one_line(typed)
        };
        Some((question, shown))
    }

    /// What the page says under its lines: what came of what it asked, why it could not, or that it waits on the
    /// daemon. `true` where it refuses.
    pub fn notice(&self) -> Option<(String, bool)> {
        match (&self.said, self.busy()) {
            (Some((said, refusing)), _) => Some((said.clone(), *refusing)),
            (None, true) => Some(("Asking the daemon.".to_owned(), false)),
            (None, false) => None,
        }
    }

    /// The lines the page shows now, each name as `fit` shows it, with what `down` says of the link to a member
    /// that is down, by its name.
    pub fn lines(&self, fit: &dyn Fit, down: &dyn Fn(&str) -> Option<Disconnected>) -> Vec<Line> {
        let mut lines = Lines { fit, marked: self.marked(), drawn: Vec::new() };
        match (&self.group, &self.choosing, &self.opened) {
            (None, _, _) => lines.said("Asking the daemon which machines are in this machine's group.", 0),
            (_, Some(on), _) => self.choice_lines(&mut lines, on),
            (Some(group), None, Some(Destination::Here)) => self.local_lines(&mut lines, group),
            (Some(group), None, Some(Destination::Add)) => self.device_lines(&mut lines, group),
            (Some(group), None, _) => match self.shown_member() {
                Some(member) => self.view_lines(&mut lines, member, down),
                None => self.list_lines(&mut lines, group),
            },
        }
        lines.drawn
    }

    fn local_availability(&self, group: &MachinesListed) -> Option<Cell> {
        if group.members.is_empty() {
            return None;
        }
        let connected = group.members.iter().any(|member| member.connected);
        Some(self.availability(if connected { Availability::Online } else { Availability::Offline }))
    }

    fn list_lines(&self, lines: &mut Lines, group: &MachinesListed) {
        let fit = lines.fit;
        if joining(group) {
            lines.said("This machine hasn’t joined a group yet.", 0);
        } else if !group.hub.is_empty() {
            lines.text(format!("Hub · {}", fit.one_line(&group.hub)));
        }
        let local_kind = self.reachable.as_ref().map(|here| match (here.needs_kind, joining(group)) {
            (true, true) => "Local only",
            (true, false) => "Choose a kind",
            (false, _) => kind_title(here.kind),
        });
        let here = local_label(fit, group);
        let local_kind = local_kind.map(|kind| Cell::new(kind, Tone::Muted));
        lines.machine(Row::Open(Destination::Here), here, local_kind, self.local_availability(group));
        for member in &group.members {
            lines.machine(
                Row::Open(Destination::Member(member.name.clone())),
                fit.one_line(&member.name),
                Some(Cell::new(kind_title(member.kind), Tone::Muted)),
                Some(self.availability(member.availability())),
            );
        }
        lines.drawn.push(Line::Gap);
        let action = pairing_title(group);
        lines.action(Row::Open(Destination::Add), action);
        if group.can_create_group && !self.lost {
            lines.action(Row::CreateGroup, "Create a group");
        }
    }

    fn local_lines(&self, lines: &mut Lines, group: &MachinesListed) {
        let fit = lines.fit;
        let members = &group.members;
        let name = Cell::new(local_label(fit, group), Tone::Foreground);
        lines.drawn.push(Line::Heading { cells: vec![name], right: self.local_availability(group) });
        if self.lost {
            lines.said("Waiting for this machine's daemon.", 0);
        } else {
            let links: Vec<_> =
                members.iter().filter(|member| member.connected).map(|member| fit.one_line(&member.name)).collect();
            if !links.is_empty() {
                lines.said(&format!("Connected to {}", links.join(", ")), 0);
            }
        }
        lines.drawn.push(Line::Gap);
        if let Some((listed, code)) = self.invitation() {
            let name = fit.one_line(&listed.name);
            let address = self.reachable.as_ref().map_or(&[][..], |here| &here.listening[..]);
            lines.action(Row::CopyLink, "Copy pairing link");
            if address.is_empty() {
                lines.said_in("No address to share. Check the network and refresh.", 4, Tone::Warning);
            } else {
                lines.drawn.push(Line::Secret { text: pairing_link(address, code), code: false });
                lines.said(&format!("On {name}, choose Paste a pairing link. Keep this link private."), 4);
                lines.said(&format!("Or enter {} and this code", address[0]), 4);
            }
            lines.drawn.push(Line::Secret { text: code.written(), code: true });
        }
        for listed in self.unused() {
            let name = fit.one_line(&listed.name);
            let left = lasting(listed.expires - self.now);
            lines.action(Row::Code(listed.id), &format!("Revoke link for {name} · expires in {left}"));
        }
        if self.unused().next().is_some() {
            lines.drawn.push(Line::Gap);
        }
        let untold = || vec![Cell::new("not yet told by the daemon", Tone::Muted)];
        let kind = match &self.reachable {
            Some(Reachability { needs_kind: true, .. }) if joining(group) => {
                vec![
                    Cell::new("Local only", Tone::Foreground),
                    Cell::new("Connect a machine to share work", Tone::Muted),
                ]
            }
            Some(Reachability { needs_kind: true, .. }) => vec![Cell::new("Choose a kind", Tone::Foreground)],
            Some(Reachability { kind, .. }) => {
                vec![Cell::new(kind_title(*kind), Tone::Foreground), Cell::new(kind_shortly(*kind), Tone::Muted)]
            }
            None => untold(),
        };
        lines.setting(Row::Kind, "Kind", Width::Label, kind);
        match &self.reachable {
            Some(Reachability { by, listening, needs_kind, .. }) => {
                let value = match by {
                    None => Cell::new("No one yet", Tone::Muted),
                    Some(by) => Cell {
                        text: reachable_by(*by).to_owned(),
                        tone: Tone::Foreground,
                        shorter: Some(reachable_by_shortly(*by).to_owned()).filter(|short| short != reachable_by(*by)),
                    },
                };
                lines.setting(Row::Reachable, "Can be reached by", Width::Label, vec![value]);
                if let Some(on) = self.reachable.as_ref().and_then(|here| here.lan) {
                    let state = if on { "On" } else { "Off" };
                    lines.setting(Row::Lan, "Local network", Width::Label, vec![Cell::new(state, Tone::Foreground)]);
                }
                if listening.is_empty() && (!*needs_kind || !members.is_empty()) {
                    let reason = if by.is_none() {
                        "Other machines cannot manage this one yet. Choose how it can be reached and check Tailscale or the listening address."
                    } else {
                        "No listener is active. Check Tailscale or the listening address in the daemon log."
                    };
                    lines.said_in(reason, 4, Tone::Warning);
                }
                if !listening.is_empty() {
                    let value = addresses(listening);
                    lines.drawn.push(Line::Detail { name: "Listening at".to_owned(), value });
                }
            }
            None => lines.setting(Row::Reachable, "Can be reached by", Width::Label, untold()),
        }
        if !group.dialed_at.is_empty() && self.reachable.as_ref().is_some_and(|here| here.listening != group.dialed_at)
        {
            let value = addresses(&group.dialed_at);
            lines.drawn.push(Line::Detail { name: "Dialed by the group at".to_owned(), value });
        }
        self.startup_line(lines, Width::Label);
    }

    fn device_lines(&self, lines: &mut Lines, group: &MachinesListed) {
        let fit = lines.fit;
        lines.text(pairing_title(group).to_owned());
        if let Some(release) = &self.release {
            let running = fit.one_line(&release.running);
            lines.said(&format!("This machine · Daemon {running} · {:?} updates", release.channel), 0);
        }
        lines.drawn.push(Line::Gap);
        if self.offer_tailnet() {
            lines.action(Row::Tailnet, "Allow my Tailscale devices");
            lines.said("Start here, then select this machine on your other device.", 4);
        } else if matches!(self.tailnet, Some(Ok(_))) {
            lines.text("Your Tailscale devices".to_owned());
        }
        match &self.tailnet {
            None => lines.said("Asking Tailscale for this machine's devices.", 4),
            Some(Err(_)) => {}
            Some(Ok(available)) => {
                if !available.is_empty() {
                    lines.said("Select a device that already allows connections.", 4);
                }
                for device in available {
                    let addresses = device.addresses.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
                    let online = match device.online {
                        true => Cell::new("online", Tone::Success),
                        false => Cell::new("offline", Tone::Warning),
                    };
                    let mark = device.addresses.first().copied().map(|address| Mark::Row(Row::Device(address)));
                    lines.drawn.push(Line::Machine {
                        chosen: mark.is_some() && mark == lines.marked,
                        mark,
                        name: fit.one_line(&device.name),
                        beside: Some(Cell::new(addresses, Tone::Muted)),
                        right: Some(online),
                    });
                }
                if available.is_empty() {
                    lines.said("No other devices found on this Tailscale account.", 4);
                }
            }
        }
        if !matches!(self.tailnet, Some(Err(_))) {
            lines.drawn.push(Line::Gap);
        }
        lines.action(Row::MakeLink, "Create a pairing link");
        lines.said("Copy a private link. It works once for five minutes.", 4);
        lines.action(Row::ByCode, "Paste a pairing link");
        lines.said("Use a link from your other machine, or enter its address and code.", 4);
        if self.reachable.as_ref().is_some_and(|here| here.lan == Some(false)) {
            lines.drawn.push(Line::Gap);
            lines.action(Row::Lan, "Connect over local network");
            lines.said("Use a link on the same network without Tailscale.", 4);
        }
        if let Some(Err(reason)) = &self.tailnet {
            lines.drawn.push(Line::Gap);
            lines.said(&shown_reason(fit, reason), 0);
        }
    }

    fn choice_lines(&self, lines: &mut Lines, on: &Choosing) {
        let heading = match on {
            Choosing::Reach(_) => {
                let listening = self.reachable.as_ref().map_or(&[][..], |reachable| &reachable.listening[..]);
                let listens = match listening {
                    [] => "listens nowhere".to_owned(),
                    listening => format!("listens at {}", addresses(listening)),
                };
                vec![Cell::new("Can be reached by", Tone::Foreground), Cell::new(listens, Tone::Muted)]
            }
            Choosing::Kind(None, _) => vec![Cell::new("Kind of this machine", Tone::Foreground)],
            Choosing::Kind(Some(name), _) => vec![
                Cell::new(format!("Kind of {}", lines.fit.one_line(name)), Tone::Foreground),
                Cell::new("set by asking it, while it can be dialed", Tone::Muted),
            ],
        };
        lines.drawn.push(Line::Heading { cells: heading, right: None });
        if matches!(on, Choosing::Kind(None, _))
            && self.reachable.as_ref().is_some_and(|here| here.needs_kind && here.by.is_none())
        {
            lines.said("Setup enables listening on Tailscale if installed. Your other devices signed in as you can then pair without a code.", 0);
        }
        lines.drawn.push(Line::Gap);
        let now = self.chosen_now(on);
        for choice in on.among() {
            let (title, means) = match &choice {
                Choosing::Reach(by) => (reachable_by(*by), lets_in(*by)),
                Choosing::Kind(_, kind) => (kind_title(*kind), kind_means(*kind)),
            };
            lines.drawn.push(Line::Value {
                chosen: *on == choice,
                in_force: now.as_ref() == Some(&choice),
                name: title.to_owned(),
                mark: Mark::Choice(choice.clone()),
            });
            lines.said(means, 6);
            if let Some((_, reason)) = self.refused.as_ref().filter(|(refused, _)| *refused == choice) {
                lines.said_in(&format!("Cannot set it: {reason}"), 6, Tone::Error);
            }
        }
    }

    fn view_lines(&self, lines: &mut Lines, member: &Member, down: &dyn Fn(&str) -> Option<Disconnected>) {
        let fit = lines.fit;
        let name = fit.one_line(&member.name);
        let reached = member.can_be_dialed();
        let disconnected = down(&member.name).filter(|_| reached && !member.off && !self.lost);
        lines.drawn.push(Line::Heading {
            cells: vec![Cell::new(name.clone(), Tone::Foreground), Cell::new(kind_title(member.kind), Tone::Muted)],
            right: Some(self.availability(member.availability())),
        });
        if self.lost {
            lines.said("Waiting for this machine's daemon.", 0);
        } else if let Some(links) = pairing::connections(member, |name| fit.one_line(name)) {
            lines.said(&links, 0);
        } else if member.availability() == Availability::Unknown {
            lines.said("Some members cannot report their connections right now.", 0);
        }
        lines.drawn.push(Line::Gap);
        if reached {
            lines.said(&format!("Address   {}", addresses(&member.addresses)), 0);
        }
        if !self.lost {
            lines.said(&self.direct_link(member), 0);
        }
        if let Some(disconnected) = disconnected {
            let reason = shown_reason(fit, &disconnected.reason);
            let said = |action: &str| format!("{action} outgoing connection. {reason}");
            let said = match (down::apart(&name, disconnected.outage), disconnected.outage) {
                (Some(apart), _) => format!("{apart}."),
                (None, Outage::Untried) => "Trying to connect directly.".to_owned(),
                (None, Outage::Retrying) => said("Retrying the"),
                (None, _) => said("Could not open an"),
            };
            lines.said(&said, 0);
        }
        if !reached && !member.connected && !self.lost {
            lines.said("This member has no known listening address.", 0);
        }
        if !member.connected
            && let Some(unreached) = self.unreached(&name)
        {
            lines.said(&unreached, 0);
        }
        lines.drawn.push(Line::Gap);
        for row in self.member_rows() {
            let switch = match row {
                Row::Switch(switch) => switch,
                Row::TransferHub => {
                    let to = vec![Cell::new(format!("to {name}"), Tone::Muted)];
                    lines.setting(Row::TransferHub, "Transfer hub", Width::Switch, to);
                    continue;
                }
                _ => {
                    self.startup_line(lines, Width::Switch);
                    continue;
                }
            };
            let (title, value, means) = match switch {
                Switch::On => {
                    let (value, means) = match is_on(member, switch) {
                        true => ("Yes", "Switch off here and keep in the group"),
                        false => ("No ", "Off here, still in the group"),
                    };
                    ("Switched on", Some(value), means)
                }
                Switch::Kind => {
                    let means = if reached { kind_shortly(member.kind) } else { "as the group last heard it" };
                    ("Kind", Some(kind_title(member.kind)), means)
                }
                Switch::Remove => ("Remove from the group", None, "for every machine in the group"),
            };
            let mut cells: Vec<Cell> = value.map(|value| Cell::new(value, Tone::Foreground)).into_iter().collect();
            cells.push(Cell::new(means, Tone::Muted));
            lines.setting(Row::Switch(switch), title, Width::Switch, cells);
        }
    }

    fn startup_line(&self, lines: &mut Lines, width: Width) {
        let (state, hint) = match &self.startup {
            Some(Startup::Known { enabled: true, .. }) => ("On", "Runs in the background. No window opens."),
            Some(Startup::Known { enabled: false, .. }) => ("Off", "Starts when you open either interface"),
            Some(Startup::Pending(_, true)) => ("Saving…", ""),
            Some(Startup::Failed(_)) => ("Unavailable", ""),
            _ if self.lost => ("Unknown", ""),
            _ => ("Checking…", ""),
        };
        let cells = vec![Cell::new(state, Tone::Foreground), Cell::new(hint, Tone::Muted)];
        lines.setting(Row::Startup, "Start server at login", width, cells);
        if let Some(Startup::Failed(reason)) = &self.startup {
            lines.said(&shown_reason(lines.fit, reason), 4);
        }
    }

    fn request_startup(&mut self, enabled: Option<bool>, asking: &mut impl Asking<Ticket = T>) {
        let machine = match &self.opened {
            Some(Destination::Here) => None,
            Some(Destination::Member(name)) => Some(name.clone()),
            _ => return,
        };
        let ticket = asking.startup(machine, enabled);
        self.startup = Some(Startup::Pending(ticket, enabled.is_some()));
    }

    fn availability(&self, status: Availability) -> Cell {
        let status = if self.lost { Availability::Unknown } else { status };
        let tone = match status {
            Availability::Online => Tone::Success,
            Availability::Offline | Availability::Unknown => Tone::Muted,
        };
        Cell::new(pairing::availability(status), tone)
    }

    fn direct_link(&self, member: &Member) -> String {
        match (member.connected, member.last_connected) {
            (true, Some(since)) => format!("Direct connection for {}", lasting(self.now.saturating_sub(since))),
            (true, None) => "Direct connection active".to_owned(),
            (false, Some(at)) => format!("No direct connection. Last connected here at {}", crate::amounts::clock(at)),
            (false, None) => "No direct connection to this machine.".to_owned(),
        }
    }

    fn unreached(&self, name: &str) -> Option<String> {
        match &self.reachable {
            Some(Reachability { listening, .. }) if listening.is_empty() => {
                Some(format!("This machine has no listening address for {name} to dial."))
            }
            _ => None,
        }
    }
}

/// The lines as they are made, with the row the cursor is on.
struct Lines<'a> {
    fit: &'a dyn Fit,
    marked: Option<Mark>,
    drawn: Vec<Line>,
}

impl Lines<'_> {
    fn chosen(&self, row: &Row) -> bool {
        matches!(&self.marked, Some(Mark::Row(marked)) if marked == row)
    }

    fn machine(&mut self, row: Row, name: String, beside: Option<Cell>, right: Option<Cell>) {
        let chosen = self.chosen(&row);
        self.drawn.push(Line::Machine { mark: Some(Mark::Row(row)), chosen, name, beside, right });
    }

    fn setting(&mut self, row: Row, name: &str, width: Width, cells: Vec<Cell>) {
        let chosen = self.chosen(&row);
        self.drawn.push(Line::Setting { mark: Mark::Row(row), chosen, name: name.to_owned(), width, cells });
    }

    fn action(&mut self, row: Row, name: &str) {
        let chosen = self.chosen(&row);
        self.drawn.push(Line::Action { mark: Mark::Row(row), chosen, name: name.to_owned() });
    }

    fn text(&mut self, text: String) {
        self.drawn.push(Line::Heading { cells: vec![Cell::new(text, Tone::Foreground)], right: None });
    }

    fn said(&mut self, said: &str, indent: u8) {
        self.said_in(said, indent, Tone::Muted);
    }

    fn said_in(&mut self, said: &str, indent: u8, tone: Tone) {
        self.drawn.push(Line::Said { text: said.to_owned(), indent, tone });
    }
}

/// If nothing of it shows, words that say so, so that the words around it still say something true.
fn shown_reason(fit: &dyn Fit, reason: &str) -> String {
    match fit.one_line(reason) {
        reason if reason.is_empty() => "the reason given shows as nothing".to_owned(),
        reason => reason,
    }
}

fn can_transfer(group: &MachinesListed, member: &Member) -> bool {
    group.is_hub && !member.off && member.can_be_dialed()
}

fn initial_row(group: &MachinesListed) -> Row {
    Row::Open(if group.members.is_empty() { Destination::Add } else { Destination::Here })
}

/// This machine, by the name the group knows it by where it has learned one.
fn local_label(fit: &dyn Fit, group: &MachinesListed) -> String {
    match &group.local_name {
        Some(name) => format!("{} (this machine)", fit.one_line(name)),
        None => pairing::THIS_MACHINE.to_owned(),
    }
}

fn addresses(addresses: &[SocketAddr]) -> String {
    addresses.iter().map(SocketAddr::to_string).collect::<Vec<_>>().join(", ")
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
        MachineKind::Controller => "Send work to other machines. No projects or agents run here.",
        MachineKind::Worker => "Receive delegated work from the group. Start new conversations on another machine.",
        MachineKind::Both => "Start conversations here, send work and receive work from the group.",
    }
}

/// Said of a member that cannot be dialed.
fn kind_set_there(name: &str) -> String {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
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

/// Whether enter on the switch takes something away, which is confirmed first.
fn is_on(member: &Member, switch: Switch) -> bool {
    match switch {
        Switch::On => !member.off,
        Switch::Kind => false,
        Switch::Remove => true,
    }
}
