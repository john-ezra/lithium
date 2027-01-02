//! Group membership and pairing, and the connection and startup settings of one machine, with the phones paired with
//! it. What the page shows is what this machine's daemon last told, never what the page asked. What it asks goes
//! through [`Asking`], which each app implements over what it sends with, and comes back to [`MachinesPage::heard`];
//! what it shows comes out as [`Line`]s, which each app draws.
//!
//! A machine held as `Option<String>` is a member by the daemon's name for it, or this machine where `None`. Remove from
//! the group removes the machine for every member, not for one device alone, since every member holds the one group.
//!
//! A pairing code is a secret while it lives. The page holds the one it made only while it shows, and what is typed
//! where a code may be is never kept where it would show again.

mod group;
mod trust;

use self::group::{Flow, Stage};
use crate::daemons::{MachinesListed, Reachability};
use crate::data::{
    Availability, HubAction, MachineAccess, Member, PairingCode, PairingGoal, PairingPlan, PairingRequest, PhoneCode,
    Phones, ReachableBy, ReleaseStatus, UnusedCode, WorkSwitches,
};
use crate::down;
use crate::home::{joining, pairing_title};
use crate::keys::{Command, Hint, Key, KeyCode, Modifiers, Press};
use crate::link::{Disconnected, Outage};
use crate::pairing::{
    self, ADDRESS_FAULT, NOT_ASKED, PairingLink, answered, is_pairing_link, lasting, pairing_link, read_pairing_link,
};
use crate::palette::Tone;
use crate::response::Response;
use crate::response::machines::MachinesResponse;
use crate::revision::Revision;
use crate::settings::Fit;
use lithium_protocol::machines::{RUN_THREADS, TAKE_WORK};
pub use lithium_remote::qr::{Qr, Stretch};
use std::net::SocketAddr;

/// What an app asks of the daemons for the machines page, and what it reads of them. Each is asked of this machine's
/// daemon, and heard as [`MachinesPage::heard`].
pub trait Asking {
    type Ticket: Copy + Eq;

    fn ask(&mut self, asked: Asked) -> Self::Ticket;
    fn stop_hearing(&mut self, ticket: Self::Ticket);
    /// This machine's version and release channel.
    fn release_status(&mut self) -> Self::Ticket;
    /// Startup at login of this machine, or of the member named; read where `enabled` is `None`, else set.
    fn startup(&mut self, machine: Option<String>, enabled: Option<bool>) -> Self::Ticket;
    /// The phones of the member named, which answers at once where `known` is not what it holds, and else once that
    /// changes or after half a minute.
    fn phones(&mut self, machine: String, known: Option<Phones>) -> Self::Ticket;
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
    Allow(String, MachineAccess),
    Approve(PairingRequest, MachineAccess),
    InspectPairing { name: String, link: PairingLink },
    Discover,
    ConfirmPairing(Box<PairingPlan>),
    Hub(HubAction),
    Forget(String),
    Switch { name: String, on: bool },
    SetReachability(ReachableBy),
    SetLan(bool),
    SetAccess { machine: Option<String>, access: MachineAccess },
    Revoke(Option<String>, u64),
    AllowPhone(Option<String>),
    ForgetPhone(Option<String>, String),
}

impl Asked {
    /// What is said once the daemon answers that it is done.
    fn done(&self, fit: &dyn Fit) -> Option<String> {
        match self {
            Asked::Forget(name) => Some(pairing::forgot(&fit.one_line(name))),
            Asked::Approve(request, access) => Some(request.approved_as(*access)),
            Asked::Revoke(_, code) => Some(pairing::revoked(*code)),
            Asked::ForgetPhone(machine, name) => {
                let machine = machine.as_deref().map(|machine| fit.one_line(machine));
                Some(pairing::forgot_phone(&fit.one_line(name), machine.as_deref()))
            }
            _ => None,
        }
    }

    /// Whether it is asked of a member about its phones, which the member then tells of, and the group does not.
    fn of_member_phones(&self) -> bool {
        matches!(self, Asked::Revoke(Some(_), _) | Asked::AllowPhone(Some(_)) | Asked::ForgetPhone(Some(_), _))
    }
}

/// What the app does once the page has gone on from what it shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Leave {
    /// Back past the page's first view: to Settings where it was opened from there, and else away.
    Back,
    /// Pairing may require an update on this machine.
    Updates,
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
    Access,
    Reachable,
    Startup,
    /// A phone paired with the machine the page shows, by the name it is kept under, which no other has there.
    Phone(String),
    PairPhone,
    Code(u64),
    Request(u32),
    Switch(Switch),
    Tailnet,
    Lan,
    MakeLink,
    CopyLink,
    Form,
    Join,
    Tailscale,
    LocalNetwork,
    CheckAgain,
    Device([u8; 32]),
    ByCode,
    Manual,
    NetworkLink,
    ExistingLink,
    HubHere,
    HubThere,
    UseAs(AccessRow),
    PeerName,
    Review,
}

/// What a click on a line puts the cursor on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    Row(Row),
    Choice(Choosing),
}

/// What is chosen among, with the choice the cursor is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choosing {
    Reach(ReachableBy),
    /// The access of this machine, or of a member by its name, as the hub holds it: each change is asked as it is made.
    Access(Option<String>, AccessRow),
    /// The access a link grants, or a request is approved with, which nothing holds yet. Choosing limited or full
    /// goes on, and `work` is how the work switches stand for full.
    Grant {
        name: String,
        request: Option<u32>,
        work: WorkSwitches,
        on: AccessRow,
    },
}

/// A row of where access is chosen: limited or full, then the two work switches of full access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessRow {
    Limited,
    Full,
    RunThreads,
    TakeWork,
}

impl AccessRow {
    const ALL: [Self; 4] = [Self::Limited, Self::Full, Self::RunThreads, Self::TakeWork];

    fn of(access: MachineAccess) -> Self {
        if access.has_full_access() { Self::Full } else { Self::Limited }
    }

    /// How the work switch it is stands in `work`. Limited and full are no switch.
    fn switch(self, work: WorkSwitches) -> Option<bool> {
        match self {
            Self::RunThreads => Some(work.run_threads),
            Self::TakeWork => Some(work.take_work),
            Self::Limited | Self::Full => None,
        }
    }

    /// `work` with the work switch it is turned the other way.
    fn turned(self, work: WorkSwitches) -> Option<WorkSwitches> {
        match self {
            Self::RunThreads => Some(WorkSwitches { run_threads: !work.run_threads, ..work }),
            Self::TakeWork => Some(WorkSwitches { take_work: !work.take_work, ..work }),
            Self::Limited | Self::Full => None,
        }
    }

    /// What choosing it among the rows for a machine that has `kept` gives the machine: limited, full with the work
    /// switches it has, or full with one of them turned.
    fn chosen(self, kept: MachineAccess) -> Option<MachineAccess> {
        match self {
            Self::Limited => Some(MachineAccess::Limited),
            Self::Full => Some(MachineAccess::Full(kept.work())),
            switch => switch.turned(kept.work()).filter(|_| kept.has_full_access()).map(MachineAccess::Full),
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Limited => MachineAccess::Limited.title(),
            Self::Full => MachineAccess::STANDALONE.title(),
            Self::RunThreads => RUN_THREADS,
            Self::TakeWork => TAKE_WORK,
        }
    }

    fn means(self) -> &'static str {
        match self {
            Self::Limited => {
                "Does the work it is handed. Other machines’ conversations, files and terminals stay private."
            }
            Self::Full => {
                "Opens the group’s conversations, files and terminals, sends work to other machines and manages the group."
            }
            Self::RunThreads => "Hosts projects and starts your threads.",
            Self::TakeWork => "Agents on other machines can delegate tasks to it and read its threads.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    On,
    Access,
    Remove,
}

const REACHES: [ReachableBy; 2] = [ReachableBy::Code, ReachableBy::Tailscale];

#[derive(Clone, Debug)]
enum Prompt {
    Link,
    Address,
    Code(SocketAddr),
    PeerName,
    InviteName,
    Review,
    Tailnet,
    Lan(Option<String>),
    CreateGroup,
    TransferHub(String),
    TurnOff(Switch, Asked),
    /// Of this machine, or of a member by its name.
    Access(Option<String>, MachineAccess),
    Startup(bool),
    /// A code of this machine, or of a member by its name, with who the code is for.
    Revoke(Option<String>, u64, String),
    Approve(PairingRequest, MachineAccess),
    /// A phone of this machine, or of a member by its name.
    RemovePhone(Option<String>, String),
}

impl Prompt {
    /// Whether it is a question to confirm, where the others take what is typed.
    fn confirms(&self) -> bool {
        matches!(
            self,
            Self::Review
                | Self::Tailnet
                | Self::Lan(_)
                | Self::CreateGroup
                | Self::TransferHub(_)
                | Self::TurnOff(..)
                | Self::Access(..)
                | Self::Startup(_)
                | Self::Approve(..)
                | Self::Revoke(..)
                | Self::RemovePhone(..)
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

/// The daemon keeps what the code is for and when it runs out; the page alone holds what it reads. A machine's code
/// and a phone's are made on different views, so the page holds one at a time.
struct Code {
    id: u64,
    code: PairingCode,
    /// For a phone, which the daemon lists only after it has told that the code was used.
    phone: bool,
    /// Where the daemon that made it listened then. A member's link is made of these, and this machine's of where
    /// its daemon says it listens now.
    listening: Vec<SocketAddr>,
}

/// The phones of the member whose connection the page shows. The group is not told of them, so the member is asked,
/// and asked again each time it answers, which it does once they are no longer as the page knows them.
struct Followed<T> {
    told: Option<Phones>,
    waits: Option<T>,
    /// Why the member could not be asked, until the page asks again.
    failed: Option<String>,
}

impl<T> Default for Followed<T> {
    fn default() -> Self {
        Self { told: None, waits: None, failed: None }
    }
}

enum Startup<T> {
    Pending(T, bool),
    Known { enabled: bool, uses_linger: bool },
    Failed(String),
}

/// What the page shows, a line at a time, for the app to draw.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    /// A machine or a phone of a list: its name, in a column as wide as the widest name among the lines about it, what
    /// is said beside it, and a machine's availability at the right. A device with no address to pair at has no mark.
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
    /// The link under it as a QR code, for a phone's camera, and as secret as the link. The app draws its squares dark
    /// on a light ground whatever the theme.
    Qr(Qr),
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

/// How wide a setting's name is set: a machine's own settings, as wide as "Dialed by the group at", a member's
/// switches, a little wider, or the work switches of full access, as wide as the longer of their names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Width {
    Label,
    Switch,
    Work,
}

impl Width {
    /// In characters, as a terminal sets it.
    pub fn characters(self) -> usize {
        match self {
            Width::Label => "Dialed by the group at".len(),
            Width::Switch => 24,
            Width::Work => TAKE_WORK.len(),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Origin {
    Command,
    Membership,
    Connection,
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
    origin: Origin,
    paired: Option<crate::welcome::Setup>,
    flow: Flow,
    release: Option<ReleaseStatus>,
    reading_release: Option<T>,
    startup: Option<Startup<T>>,
    theirs: Followed<T>,
    /// Waits apart from `waiting`, as Tailscale may be slow to answer and nothing else on the page waits on it.
    listing: Option<T>,
    cursor: Option<Row>,
    choosing: Option<Choosing>,
    invite_after_access: Option<String>,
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

impl<T: Copy + Eq> Default for MachinesPage<T> {
    fn default() -> Self {
        Self {
            group: None,
            lost: false,
            now: 0,
            reachable: None,
            opened: None,
            origin: Origin::Command,
            paired: None,
            flow: Flow::default(),
            release: None,
            reading_release: None,
            startup: None,
            theirs: Followed::default(),
            listing: None,
            cursor: None,
            choosing: None,
            invite_after_access: None,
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
    fn start(&mut self, origin: Origin, asking: &mut impl Asking<Ticket = T>) {
        self.close(asking);
        self.origin = origin;
        self.paired = None;
        self.said = None;
        self.release = None;
        self.follow(asking);
    }

    /// Open the connection and startup settings of one machine, independently of group membership.
    pub fn connection(&mut self, machine: Option<String>, asking: &mut impl Asking<Ticket = T>) {
        self.start(Origin::Connection, asking);
        self.opened = Some(machine.map_or(Destination::Here, Destination::Member));
        self.cursor = self.rows_in_order().into_iter().next();
        self.request_startup(None, asking);
        self.follow_phones(asking);
    }

    /// Settings opens the group. A command opens it at the requested pairing step.
    pub fn open(&mut self, command: Option<Command>, asking: &mut impl Asking<Ticket = T>) {
        self.start(if command.is_some() { Origin::Command } else { Origin::Membership }, asking);
        self.cursor = self.group.as_ref().map(initial_row);
        match command {
            Some(Command::CreatePairingLink) => {
                self.cursor = Some(Row::MakeLink);
                self.make_link(self.other_name(2));
            }
            Some(command) => self.begin(command, asking),
            None => self.send(Asked::Refresh, asking),
        }
    }

    /// A group can be joined through any member, including one that hosts no projects.
    pub fn take_paired(&mut self) -> Option<crate::welcome::Setup> {
        self.paired.take()
    }

    /// Whether it was opened from Settings, which going back returns to.
    pub fn from_settings(&self) -> bool {
        self.origin != Origin::Command
    }

    /// The page is put away: what it opened, and what it read of startup, go.
    pub fn close(&mut self, asking: &mut impl Asking<Ticket = T>) {
        self.cancel_pairing(asking);
        self.hidden();
    }

    fn cancel_pairing(&mut self, asking: &mut impl Asking<Ticket = T>) -> bool {
        let Some((ticket, _)) =
            self.waiting.take_if(|(_, asked)| matches!(asked, Asked::ConfirmPairing(plan) if plan.code.is_none()))
        else {
            return false;
        };
        asking.stop_hearing(ticket);
        self.flow.pending = None;
        true
    }

    fn hidden(&mut self) {
        self.opened = None;
        self.startup = None;
        self.theirs = Followed::default();
        self.code = None;
        self.flow = Flow::default();
        self.listing = None;
        self.reading_release = None;
        (self.asking, self.apart, self.choosing, self.refused, self.invite_after_access) =
            (None, None, None, None, None);
        self.cancel_read();
        self.waiting.take_if(|(_, asked)| matches!(asked, Asked::Allow(..) | Asked::AllowPhone(_)));
    }

    /// A question about a member goes once anything of it the view switches changes, so what is confirmed is always
    /// asked of the member as it shows.
    fn listed(&mut self, group: MachinesListed) {
        let paired = match self.there() {
            Some(_) => None,
            None => self.brought(group.phones.as_ref()),
        };
        self.code.take_if(|made| !made.phone && group.codes.iter().all(|code| code.id != made.id));
        let listed = |name: &str| group.members.iter().find(|member| member.name == name);
        let asked = self.asking.as_ref().map(|(prompt, _)| prompt).or(self.apart.as_ref());
        let changed = match asked {
            Some(Prompt::Approve(request, _)) => !group.pairing_requests.contains(request),
            Some(Prompt::CreateGroup) => !group.can_create_group,
            Some(Prompt::Access(machine, _)) => self.group.as_ref().is_some_and(|before| {
                before.member_names != group.member_names
                    || machine.as_ref().is_some_and(|name| {
                        !listed(name)
                            .zip(self.member(name))
                            .is_some_and(|(now, then)| !now.off && now.access == then.access)
                    })
            }),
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
        if let Some(Destination::Member(name)) = &self.opened {
            let shown = listed(name);
            if !shown.is_some_and(|member| !member.off) {
                self.theirs = Followed::default();
            }
            if shown.is_none() {
                if self.origin == Origin::Connection {
                    self.startup = None;
                } else {
                    self.back();
                }
            }
        }
        self.choosing.take_if(|choosing| matches!(choosing, Choosing::Access(Some(name), _) if listed(name).is_none()));
        self.keeping_cursor(|page| {
            if page.group.is_none() && page.opened.is_none() {
                page.cursor = Some(initial_row(&group));
            }
            (page.group, page.lost) = (Some(group), false);
        });
        if let Some(row) = paired.filter(|row| self.rows_in_order().contains(row)) {
            self.cursor = Some(row);
        }
        (self.listed_since_asked, self.settling) = (true, false);
    }

    /// A phone's code that was used is held until its phone is listed, as the daemon tells that the code was used
    /// before it lists the phone. Says the row of the phone that the code made here brought, which takes the cursor
    /// in the place of the code, once `told`, what the machine the page shows now tells of its phones, lists it.
    fn brought(&mut self, told: Option<&Phones>) -> Option<Row> {
        let told = told?;
        let made = self.code.as_ref().filter(|made| made.phone)?;
        if told.codes.iter().any(|code| code.id == made.id) {
            return None;
        }
        let before = self.phones().map_or(&[][..], |phones| &phones.paired[..]);
        let row = Row::Phone(told.paired.iter().find(|phone| !before.contains(phone))?.name.clone());
        self.code = None;
        Some(row)
    }

    /// The member the page shows answered about its phones, and is asked again: the answer to that one comes once
    /// they change.
    fn phones_told(&mut self, told: Result<Phones, String>, asking: &mut impl Asking<Ticket = T>) {
        match told {
            Ok(phones) => {
                let paired = self.brought(Some(&phones));
                self.keeping_cursor(|page| page.theirs = Followed { told: Some(phones), waits: None, failed: None });
                if let Some(row) = paired.filter(|row| self.rows_in_order().contains(row)) {
                    self.cursor = Some(row);
                }
                self.follow_phones(asking);
            }
            Err(reason) => self.theirs.failed = Some(reason),
        }
    }

    /// Asks the member the page shows for its phones, unless an ask already waits on it.
    fn follow_phones(&mut self, asking: &mut impl Asking<Ticket = T>) {
        if self.lost || self.theirs.waits.is_some() {
            return;
        }
        let Some(name) = self.there().filter(|name| self.member(name).is_some_and(|member| !member.off)) else {
            return;
        };
        let ticket = asking.phones(name.to_owned(), self.theirs.told.clone());
        self.theirs = Followed { told: self.theirs.told.take(), waits: Some(ticket), failed: None };
    }

    fn send(&mut self, asked: Asked, asking: &mut impl Asking<Ticket = T>) {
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
        self.flow = Flow::default();
        self.listing = None;
        self.release = None;
        self.reading_release = None;
        self.startup = None;
        self.theirs = Followed::default();
        self.invite_after_access = None;
        (self.reachable, self.choosing, self.refused, self.apart) = (None, None, None, None);
        self.keeping_cursor(|page| page.lost = true);
        self.asking = None;
        if self.opened == Some(Destination::Add) {
            self.opened = None;
            self.cursor = Some(Row::Open(Destination::Add));
        }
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
        // A work switch goes with the full access it belongs to, and the cursor with it to what is in force.
        if let Some(on) = self.choosing.clone()
            && !self.among(&on).contains(&on)
        {
            self.choosing = self.chosen_now(&on).or_else(|| self.among(&on).into_iter().next());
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
        if self.theirs.waits.take_if(|waits| *waits == ticket).is_some() {
            let told = match answer.map(answered) {
                Some(Ok(MachinesResponse::Phones(phones))) => Ok(phones),
                Some(Ok(_)) => Err(NOT_ASKED.to_owned()),
                Some(Err(reason)) => Err(reason),
                None => Err("No reply. Refresh to ask again.".to_owned()),
            };
            self.phones_told(told, asking);
            return true;
        }
        let ours =
            self.listing == Some(ticket) || self.waiting.as_ref().is_some_and(|(waits_on, _)| *waits_on == ticket);
        if ours {
            let response = answer.unwrap_or_else(|| Response::Refused("No reply. Please try again.".to_owned()));
            self.answered(ticket, response, asking, fit);
        }
        ours
    }

    fn answered(&mut self, ticket: T, response: Response, asking: &mut impl Asking<Ticket = T>, fit: &dyn Fit) {
        let answer = answered(response);
        if self.listing.take_if(|waits_on| *waits_on == ticket).is_some() {
            self.flow.tailnet = Some(match answer {
                Ok(MachinesResponse::Tailnet(_)) => Ok(()),
                Err(reason) => Err(reason),
                Ok(_) => Err(NOT_ASKED.to_owned()),
            });
            if self.opened == Some(Destination::Add) && matches!(self.flow.stage, Stage::Tailscale) && self.flow.ready()
            {
                self.ask(Asked::Discover, asking);
            }
            return;
        }
        if let Ok(MachinesResponse::PairingPending { id }) = answer {
            self.flow.pending = Some(id);
            return;
        }
        let Some((_, asked)) = self.waiting.take_if(|(waits_on, _)| *waits_on == ticket) else { return };
        self.flow.pending = None;
        if matches!(asked, Asked::Discover | Asked::InspectPairing { .. } | Asked::ConfirmPairing(_)) {
            return self.pairing_answer(asked, answer, fit);
        }
        if matches!(asked, Asked::SetReachability(_) | Asked::SetLan(_)) {
            let invite = self.invite_after_access.take();
            let reason = match answer {
                Ok(MachinesResponse::Reachability { listening, .. }) => {
                    if listening.is_empty() && !matches!(asked, Asked::SetLan(false)) {
                        self.said = Some(("No listening address yet. Check your network and that port 7300 is available, then refresh.".into(), true));
                    } else if let Some(name) = invite {
                        self.grant(name, None);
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
                Err(reason) => fit.reason(&reason),
                Ok(_) => NOT_ASKED.to_owned(),
            };
            if let (Asked::SetReachability(by), Some(_)) = (asked, &self.choosing) {
                self.refused = Some((Choosing::Reach(by), reason));
            } else {
                self.said = Some((format!("Cannot change how this machine can be reached: {reason}"), true));
            }
            return;
        }
        if let Asked::SetAccess { machine, access } = asked {
            let set = match answer {
                Ok(MachinesResponse::Access { machine: of, access: now }) if of == machine => {
                    let name = machine.as_deref().map(|name| fit.one_line(name));
                    pairing::access_set(name.as_deref(), access, now)
                }
                Err(reason) => Err(fit.reason(&reason)),
                Ok(_) => Err(NOT_ASKED.to_owned()),
            };
            match (set, &self.choosing) {
                (Ok(said), _) => {
                    // This machine's shows as the daemon tells of itself, and a member's as it tells of the group.
                    self.settling = match machine {
                        None => !self.reached_since_asked,
                        Some(_) => !self.listed_since_asked,
                    };
                    // The group view says when a key needs replacing, which is after a machine lost full access.
                    if !access.has_full_access() && self.group.as_ref().is_some_and(|group| !joining(group)) {
                        self.back();
                    }
                    self.said = Some((said, false));
                }
                (Err(reason), Some(on)) => self.refused = Some((on.clone(), reason)),
                (Err(reason), None) => self.said = Some((format!("Cannot set the access: {reason}"), true)),
            }
            return;
        }
        let failed = |doing: &str, reason: &str| (format!("Cannot {doing}: {}", fit.reason(reason)), true);
        let doing = match &asked {
            Asked::Hub(HubAction::Create) => "create a group",
            Asked::Hub(HubAction::Move { .. }) => "transfer the hub",
            Asked::Hub(_) => "change the hub",
            Asked::Allow(..) | Asked::AllowPhone(_) => "create a link",
            Asked::ForgetPhone(..) => "remove the phone",
            Asked::Approve(..) => "approve the request",
            Asked::Switch { on: true, .. } => "switch it on",
            Asked::Switch { on: false, .. } => "switch it off",
            Asked::Revoke(..) => "revoke the code",
            _ => "remove it from the group",
        };
        // Whether it changed what this machine's daemon tells, which the page then waits for. A member's phones are
        // told by its own answer, which a page that has gone on from it never takes, so nothing waits on that.
        let changed = !matches!(asked, Asked::Allow(..) | Asked::AllowPhone(_)) && !asked.of_member_phones();
        // What came of it shows once the member tells of its phones again, which it is asked to where no ask waits.
        if asked.of_member_phones() && answer.is_ok() {
            self.follow_phones(asking);
        }
        self.said = match (asked, answer) {
            (_, Err(reason)) => Some(failed(doing, &reason)),
            (Asked::Hub(_), Ok(MachinesResponse::Hub(summary))) => {
                self.settling = !self.listed_since_asked;
                if matches!(self.opened, Some(Destination::Member(_))) {
                    self.back();
                }
                Some((fit.one_line(&summary), false))
            }
            (Asked::Allow(..), Ok(MachinesResponse::Code { id, code, listening, .. })) => {
                self.code = Some(Code { id, code, phone: false, listening });
                self.flow = Flow::default();
                self.opened = Some(Destination::Here);
                self.cursor = Some(Row::CopyLink);
                None
            }
            (Asked::AllowPhone(_), Ok(MachinesResponse::Code { id, code, listening, .. })) => {
                self.code = Some(Code { id, code, phone: true, listening });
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
            _ => Some(failed(doing, NOT_ASKED)),
        };
    }

    /// The time moves on, `now` in seconds since the Unix epoch: codes run out.
    pub fn at(&mut self, now: u64) {
        // A code can arrive before its listing. Keep the cursor on it until the listing catches up.
        if self.good_codes().any(|(_, expires)| expires <= now) || self.requests().any(|r| r.expires <= now) {
            self.keeping_cursor(|page| page.now = now);
        } else {
            self.now = now;
        }
        if self.code.as_ref().is_some_and(|made| self.expiry(made).is_some_and(|expires| expires <= now)) {
            self.code = None;
        }
        if let Some((Prompt::Revoke(_, id, _), _)) = &self.asking
            && !self.good_codes().any(|(code, _)| code == *id)
        {
            self.asking = None;
        }
    }

    /// Whether a code made here is still good, which the page counts down.
    pub fn counts_down(&self) -> bool {
        self.good_codes().next().is_some() || self.requests().next().is_some()
    }

    fn requests(&self) -> impl Iterator<Item = &PairingRequest> {
        self.group
            .iter()
            .flat_map(|group| &group.pairing_requests)
            .filter(|r| !self.lost && r.expires > self.now && r.approved.is_none())
    }

    /// Opens where the access of a machine new to the group is chosen, on limited, with both work switches on for
    /// full. A request that asked for full access opens on it, with the work switches it asked for.
    fn grant(&mut self, name: String, request: Option<u32>) {
        let asked = request.and_then(|id| self.requests().find(|r| r.id == id)).and_then(|r| r.requested);
        let work = asked.filter(|asked| asked.has_full_access()).map_or(WorkSwitches::BOTH, MachineAccess::work);
        let on = AccessRow::of(asked.unwrap_or(MachineAccess::Limited));
        self.choosing = Some(Choosing::Grant { name, request, work, on });
        self.refused = None;
    }

    fn unused(&self) -> impl Iterator<Item = &UnusedCode> {
        self.group.iter().flat_map(|group| &group.codes).filter(|code| !self.lost && code.expires > self.now)
    }

    fn invitation(&self) -> Option<(&UnusedCode, &PairingCode)> {
        let code = self.code.as_ref().filter(|made| !made.phone)?;
        let listed = self.unused().find(|listed| listed.id == code.id)?;
        Some((listed, &code.code))
    }

    /// The member whose connection and startup settings the page shows.
    fn there(&self) -> Option<&str> {
        match &self.opened {
            Some(Destination::Member(name)) if self.origin == Origin::Connection => Some(name),
            _ => None,
        }
    }

    /// The phones of the machine the page shows: a member's as it last answered, and else this machine's as its daemon
    /// tells them with the group. A daemon that does not tell them shows nothing of phones.
    fn phones(&self) -> Option<&Phones> {
        match self.there() {
            Some(_) => self.theirs.told.as_ref(),
            None => self.group.as_ref()?.phones.as_ref(),
        }
    }

    /// When the code made here runs out, where the daemon that made it lists it as unused.
    fn expiry(&self, made: &Code) -> Option<u64> {
        let machines = self.group.iter().flat_map(|group| &group.codes).map(|code| (code.id, code.expires));
        let phones = self.phones().into_iter().flat_map(|phones| &phones.codes).map(|code| (code.id, code.expires));
        let listed = |(id, expires)| (id == made.id).then_some(expires);
        if made.phone { phones.filter_map(listed).next() } else { machines.filter_map(listed).next() }
    }

    /// Where the machine the page shows listens, for the link of the code made here: a member as it answered with
    /// the code, and this machine as its daemon says now.
    fn shared_at(&self) -> Option<&[SocketAddr]> {
        match self.there() {
            Some(_) => self.code.as_ref().map(|made| &made.listening[..]),
            None => self.reachable.as_ref().map(|here| &here.listening[..]),
        }
    }

    fn phone_codes(&self) -> impl Iterator<Item = &PhoneCode> {
        let codes = self.phones().into_iter().flat_map(|phones| &phones.codes);
        codes.filter(|code| !self.lost && code.expires > self.now)
    }

    /// The code made here for a phone, while the daemon lists it as still good.
    fn phone_invitation(&self) -> Option<&PairingCode> {
        let made = self.code.as_ref().filter(|made| made.phone)?;
        self.phone_codes().any(|listed| listed.id == made.id).then_some(&made.code)
    }

    /// Whether the codes the view lists are for phones, as a connection page's are, where any other's are for
    /// machines. The two are told apart by the view, since a member numbers its codes apart from this machine's.
    fn lists_phone_codes(&self) -> bool {
        self.origin == Origin::Connection
    }

    /// Each code still good that the view lists, by its number, with when it runs out.
    fn good_codes(&self) -> impl Iterator<Item = (u64, u64)> {
        let phones = self.lists_phone_codes();
        let machines = self.unused().filter(move |_| !phones).map(|code| (code.id, code.expires));
        machines.chain(self.phone_codes().filter(move |_| phones).map(|code| (code.id, code.expires)))
    }

    /// Who a code still good is for, as the page names them.
    fn code_for(&self, id: u64) -> Option<String> {
        match self.lists_phone_codes() {
            true => self.phone_codes().find(|code| code.id == id).map(phone_named),
            false => self.unused().find(|code| code.id == id).map(|code| code.name.clone()),
        }
    }

    /// The link of the code made here goes to the clipboard: a machine's, or on a connection page a phone's.
    pub fn copy_link(&mut self, copy: impl FnOnce(&str) -> bool) {
        let Some(listening) = self.shared_at() else { return };
        let (link, next, otherwise) = match (self.invitation(), self.phone_invitation()) {
            (Some((_, code)), _) => (pairing_link(listening, code), MACHINE_LINK_NEXT, "Use the address and code"),
            (None, Some(code)) => (code.phone_link(listening), PHONE_LINK_NEXT, "Scan the code"),
            (None, None) => return,
        };
        self.said = Some(if listening.is_empty() {
            ("No address to share. Check the network and refresh.".into(), true)
        } else if copy(&link) {
            (format!("Pairing link copied. {next}"), false)
        } else {
            (format!("Clipboard unavailable. {otherwise} instead."), true)
        });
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
        }
        if reached && let Some(reachable) = asking.reachability() {
            self.reached(reachable);
        }
        if !self.lost && self.startup.is_none() {
            self.request_startup(None, asking);
        }
        if self.theirs.told.is_none() && self.theirs.failed.is_none() {
            self.follow_phones(asking);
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
            () if press.matches("escape") && self.cancel_pairing(asking) => {
                self.said = Some(("Pairing canceled.".into(), false));
            }
            () if press.matches("escape") => return self.back(),
            () if press.matches("up") => self.cursor = rows.get(at.saturating_sub(1)).cloned(),
            () if press.matches("down") => self.cursor = rows.get((at + 1).min(rows.len().saturating_sub(1))).cloned(),
            () if press.repeat => {}
            () if self.opened == Some(Destination::Add) => {
                if !self.busy() {
                    if press.matches("u") && self.flow.offers_updates() {
                        return Some(Leave::Updates);
                    }
                    self.flow_key(press, asking);
                }
            }
            () if press.matches("r") => {
                if !matches!(self.startup, Some(Startup::Pending(..))) {
                    self.startup = None;
                }
                self.follow_phones(asking);
                self.send(Asked::Refresh, asking);
            }
            () if self.busy() => {}
            () if self.origin != Origin::Connection && press.matches("p") => self.paste_shortcut(asking),
            () if self.origin != Origin::Connection && press.matches("a") => {
                self.asking = Some((Prompt::InviteName, String::new()))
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
                    let reason = "A hub must accept connections. Open This machine > Connection & startup and choose how it can be reached.";
                    self.said = Some((reason.into(), false));
                } else {
                    self.confirm(Prompt::CreateGroup);
                }
            }
            Some(Row::TransferHub) => {
                let name = self.transfer_target()?.name.clone();
                self.confirm(Prompt::TransferHub(name));
            }
            Some(Row::Access)
                if self.can_set_access()
                    && let Some(reachable) = &self.reachable =>
            {
                let on = Choosing::Access(None, AccessRow::of(reachable.access));
                (self.choosing, self.refused) = (Some(on), None);
            }
            Some(Row::Access) => self.explain_access(),
            Some(Row::Reachable) if let Some(reachable) = &self.reachable => {
                let on = reachable.by.unwrap_or(ReachableBy::Tailscale);
                (self.choosing, self.refused) = (Some(Choosing::Reach(on)), None);
            }
            Some(Row::Request(id)) => {
                let request = self.requests().find(|r| r.id == id)?.clone();
                // Full access comes with work switches the approver may change. Anything else it asked for is
                // approved as it stands, as is an invitation into the caller's group, which leaves the caller its own.
                match request.requested {
                    Some(asked) if request.joining_as.is_some() || !asked.has_full_access() => {
                        self.confirm(Prompt::Approve(request, asked));
                    }
                    _ => self.grant(request.name, Some(id)),
                }
            }
            Some(Row::Code(id)) => {
                if let Some(name) = self.code_for(id) {
                    self.confirm(Prompt::Revoke(self.there().map(str::to_owned), id, name));
                }
            }
            Some(Row::Phone(name)) => self.confirm(Prompt::RemovePhone(self.there().map(str::to_owned), name)),
            // A member says where it listens as it answers with the code.
            Some(Row::PairPhone) => match (self.there().map(str::to_owned), &self.reachable) {
                (Some(name), _) => self.ask(Asked::AllowPhone(Some(name)), asking),
                (None, None) => {
                    let waiting = "Waiting for this machine's network settings. Try again in a moment.";
                    self.said = Some((waiting.into(), true));
                }
                (None, Some(here)) if here.listening.is_empty() => {
                    let none = "No address to share. Check this machine's network and try again.";
                    self.said = Some((none.into(), true));
                }
                (None, Some(_)) => self.ask(Asked::AllowPhone(None), asking),
            },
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
            Some(Row::Open(Destination::Add)) => self.begin(Command::Pair, asking),
            Some(Row::Open(destination)) => {
                self.opened = Some(destination);
                self.cursor = self.rows_in_order().into_iter().next();
            }
            Some(Row::Tailnet) => self.confirm(Prompt::Tailnet),
            Some(Row::Lan) => match self.reachable.as_ref()?.lan? {
                true => self.ask(Asked::SetLan(false), asking),
                false => self.confirm(Prompt::Lan(None)),
            },
            Some(Row::CopyLink) => return Some(Leave::CopyLink),
            Some(Row::MakeLink) => self.make_link(self.other_name(2)),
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
            Mark::Row(row) if self.rows_in_order().contains(&row) => self.cursor = Some(row),
            Mark::Row(_) => return false,
            Mark::Choice(on) => self.choosing = Some(on),
        }
        true
    }

    /// Text pasted where the page asks for words, on one line.
    pub fn paste(&mut self, text: &str) {
        if self.opened == Some(Destination::Add)
            && self.flow.accepts_link()
            && !self.busy()
            && is_pairing_link(text)
            && self.apart.is_none()
        {
            self.said = None;
            self.asking = Some((Prompt::Link, String::new()));
        }
        if let Some((asking, typed)) = &mut self.asking
            && !asking.confirms()
        {
            if is_pairing_link(text) && !matches!(asking, Prompt::Link | Prompt::Address) {
                self.said = Some(("Paste the link in the pairing link field.".into(), true));
                return;
            }
            typed.extend(text.chars().filter(|char| !matches!(char, '\n' | '\r')));
        }
    }

    /// Whether the page holds something typed, which a key that leaves would lose.
    pub fn has_input(&self) -> bool {
        self.asking.as_ref().is_some_and(|(prompt, typed)| !prompt.confirms() && !typed.is_empty())
    }

    fn marked(&self) -> Option<Mark> {
        self.choosing.clone().map(Mark::Choice).or_else(|| self.cursor.clone().map(Mark::Row))
    }

    fn back(&mut self) -> Option<Leave> {
        if self.opened == Some(Destination::Add) && self.flow_back() {
            return None;
        }
        let Some(destination) = self.opened.take() else { return Some(Leave::Back) };
        self.hidden();
        self.cursor = Some(Row::Open(destination));
        (self.origin != Origin::Membership).then_some(Leave::Back)
    }

    fn choice_key(&mut self, press: &Press, asking: &mut impl Asking<Ticket = T>) {
        let Some(on) = self.choosing.clone() else { return };
        let among = self.among(&on);
        let at = among.iter().position(|each| *each == on).unwrap_or(0);
        match () {
            () if press.matches("escape") => {
                (self.choosing, self.refused, self.invite_after_access) = (None, None, None)
            }
            () if press.matches("up") => self.choosing = among.get(at.saturating_sub(1)).cloned(),
            () if press.matches("down") => self.choosing = among.get((at + 1).min(among.len() - 1)).cloned(),
            () if press.repeat || self.busy() => {}
            () if press.matches("enter") => self.choose(on, asking),
            () => {}
        }
    }

    /// The rows of what `on` chooses among, the cursor on each in turn.
    fn among(&self, on: &Choosing) -> Vec<Choosing> {
        match on {
            Choosing::Reach(_) => REACHES.into_iter().map(Choosing::Reach).collect(),
            Choosing::Access(machine, _) => {
                let hub = self.group.as_ref().is_some_and(|group| match machine {
                    None => group.is_hub,
                    Some(name) => !group.is_hub && group.hub == *name,
                });
                let full = self.access_in_force(machine.as_deref()).is_some_and(MachineAccess::has_full_access);
                let rows = AccessRow::ALL.into_iter().filter(|row| match row {
                    AccessRow::Limited => !hub,
                    AccessRow::Full => true,
                    AccessRow::RunThreads | AccessRow::TakeWork => full,
                });
                rows.map(|row| Choosing::Access(machine.clone(), row)).collect()
            }
            Choosing::Grant { name, request, work, .. } => {
                // A request that asked for full access is approved with it, or not at all.
                let asked = request.and_then(|id| self.requests().find(|r| r.id == id)).and_then(|r| r.requested);
                let full = asked.is_some_and(MachineAccess::has_full_access);
                let rows = AccessRow::ALL.into_iter().filter(|row| !full || *row != AccessRow::Limited);
                rows.map(|on| Choosing::Grant { name: name.clone(), request: *request, work: *work, on }).collect()
            }
        }
    }

    /// What this machine has, or the member named, as its daemon tells it. A machine that never chose has none in
    /// force yet.
    fn access_in_force(&self, machine: Option<&str>) -> Option<MachineAccess> {
        match machine {
            None => self.reachable.as_ref().filter(|here| !here.needs_access).map(|here| here.access),
            Some(name) => Some(self.member(name)?.access),
        }
    }

    /// What is in force of what `choosing` chooses among; `None` where nothing is, or it is not known. A work switch
    /// is never what is in force, since choosing it turns it.
    fn chosen_now(&self, choosing: &Choosing) -> Option<Choosing> {
        match choosing {
            Choosing::Reach(_) => self.reachable.as_ref()?.by.map(Choosing::Reach),
            Choosing::Grant { .. } => None,
            Choosing::Access(machine, _) => {
                let held = self.access_in_force(machine.as_deref())?;
                Some(Choosing::Access(machine.clone(), AccessRow::of(held)))
            }
        }
    }

    fn choose(&mut self, on: Choosing, asking: &mut impl Asking<Ticket = T>) {
        if self.reachable.is_none() || self.chosen_now(&on).as_ref() == Some(&on) {
            return;
        }
        match on {
            Choosing::Reach(by) => self.ask(Asked::SetReachability(by), asking),
            Choosing::Grant { name, request, work, on } => {
                if let Some(work) = on.turned(work) {
                    self.choosing = Some(Choosing::Grant { name, request, work, on });
                    return;
                }
                let access = if on == AccessRow::Full { MachineAccess::Full(work) } else { MachineAccess::Limited };
                self.choosing = None;
                if let Some(id) = request {
                    let current = self.requests().find(|r| r.id == id && r.name == name).cloned();
                    if let Some(request) = current {
                        self.confirm(Prompt::Approve(request, access));
                    } else {
                        self.said = Some(("This pairing request has expired.".into(), true));
                    }
                } else {
                    self.ask(Asked::Allow(name, access), asking);
                }
            }
            Choosing::Access(..) if !self.can_set_access() => self.explain_access(),
            Choosing::Access(machine, row) => {
                // A machine that never chose starts from the work switches it has, as every other does.
                let kept = match &machine {
                    None => self.reachable.as_ref().map(|here| here.access),
                    Some(name) => self.member(name).map(|member| member.access),
                };
                let Some(access) = kept.and_then(|kept| row.chosen(kept)) else { return };
                let held = self.access_in_force(machine.as_deref());
                let grouped = self.group.as_ref().is_some_and(|group| !joining(group));
                if grouped && trust::costs(held, access) {
                    self.confirm(Prompt::Access(machine, access));
                } else {
                    self.ask(Asked::SetAccess { machine, access }, asking);
                }
            }
        }
    }

    fn turn(&mut self, switch: Switch, asking: &mut impl Asking<Ticket = T>) {
        let Some(member) = self.shown_member() else { return };
        let name = member.name.clone();
        let request = match switch {
            Switch::On => Asked::Switch { name, on: member.off },
            Switch::Access => {
                let on = Choosing::Access(Some(name), AccessRow::of(member.access));
                match self.can_set_access() {
                    true => (self.choosing, self.refused) = (Some(on), None),
                    false => self.explain_access(),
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
            Prompt::Review => {
                let Stage::Review(plan) = &self.flow.stage else { return };
                Asked::ConfirmPairing(plan.clone())
            }
            Prompt::Lan(invite) => {
                self.invite_after_access = invite;
                Asked::SetLan(true)
            }
            Prompt::Tailnet => Asked::SetReachability(ReachableBy::Tailscale),
            Prompt::CreateGroup => Asked::Hub(HubAction::Create),
            Prompt::TransferHub(name) => Asked::Hub(HubAction::Move { name }),
            Prompt::Startup(on) => return self.request_startup(Some(on), asking),
            Prompt::TurnOff(_, off) => off,
            Prompt::Access(machine, access) if self.can_set_access() => Asked::SetAccess { machine, access },
            Prompt::Access(..) => return,
            Prompt::Revoke(machine, id, _) => Asked::Revoke(machine, id),
            Prompt::Approve(request, access) => Asked::Approve(request, access),
            Prompt::RemovePhone(machine, name) => Asked::ForgetPhone(machine, name),
            Prompt::Link | Prompt::Address | Prompt::Code(_) | Prompt::InviteName | Prompt::PeerName => return,
        };
        self.ask(confirmed, asking);
    }

    fn confirmation(&self, prompt: &Prompt, fit: &dyn Fit) -> Option<Confirming> {
        let (question, says, go) = match prompt {
            Prompt::Lan(next) => (
                "Enable local network access?".to_owned(),
                "Lithium will keep listening on local networks after restart. Only share a pairing link with a machine you trust with the access you choose.".into(),
                if next.is_some() { "Enable and choose access" } else { "Enable local network" },
            ),
            Prompt::Tailnet => (
                "Accept pairing requests on Tailscale?".to_owned(),
                "Devices signed in as you can request pairing. Any machine with full access to your group can approve a device and its access.".into(),
                "Enable requests",
            ),
            Prompt::Approve(request, access) => {
                let name = fit.one_line(&request.name);
                let action = match request.joining_as {
                    Some(offered) => format!("Join the group offered by {name} with {}?", offered.name()),
                    None => format!("Add {name} with {}?", access.name()),
                };
                let means = match access {
                    MachineAccess::Limited => {
                        "A machine with limited access does the work it is handed and cannot open other machines' conversations, files or terminals.".to_owned()
                    }
                    MachineAccess::Full(_) => format!(
                        "A machine with full access can open the group's conversations, files, terminals and signed-in agents. It {}.",
                        pairing::does(*access)
                    ),
                };
                (action, format!("Check that request {} is the one you made. {means}", request.id), "Approve")
            }
            Prompt::Review => return self.review_confirmation(fit),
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
            Prompt::Access(machine, access) => {
                let held = self.access_in_force(machine.as_deref());
                return Some(trust::confirm_access(fit, machine.as_deref(), held, *access));
            }
            Prompt::Revoke(_, id, name) => {
                let pairs = if self.lists_phone_codes() { "phone" } else { "machine" };
                (
                    format!("Revoke code {id} for {}?", fit.one_line(name)),
                    format!("No {pairs} can pair with it then."),
                    "Revoke",
                )
            }
            Prompt::RemovePhone(machine, name) => {
                let (from, place) = match machine {
                    Some(machine) => (format!(" from {}", fit.one_line(machine)), "there"),
                    None => (String::new(), "here"),
                };
                (
                    format!("Remove the phone {}{from}?", fit.one_line(name)),
                    format!("Its connection ends at once, and it must be paired again to work {place}."),
                    "Remove",
                )
            }
            Prompt::TurnOff(switch, _) => {
                let shown = self.shown_member();
                let name = fit.one_line(shown.map_or("", |member| &member.name));
                match switch {
                    Switch::On => (
                        format!("Switch off {name}?"),
                        "Copy any drafts on its threads first. Its threads disappear here and tasks delegated to it \
                         from this machine are told to stop."
                            .to_owned(),
                        "Switch off",
                    ),
                    Switch::Access => return None,
                    Switch::Remove => {
                        let removes = "Copy any drafts on its threads first. Every machine in the group loses its link \
                                       to this machine, which keeps a group of its own.";
                        let says = match shown.is_some_and(|member| is_on(member, Switch::On)) {
                            true => format!("{removes} Switch it off instead to keep it."),
                            false => removes.to_owned(),
                        };
                        (format!("Remove {name} from the group?"), says, "Remove")
                    }
                }
            }
            Prompt::Link | Prompt::Address | Prompt::Code(_) | Prompt::InviteName | Prompt::PeerName => return None,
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
        let parsed = match prompt {
            Prompt::PeerName => {
                if let Stage::Review(plan) = &mut self.flow.stage
                    && !typed.is_empty()
                {
                    plan.preview.name = typed.to_owned();
                }
                self.cursor = Some(Row::Review);
                return;
            }
            Prompt::InviteName => {
                let name = if typed.is_empty() { self.other_name(2) } else { typed.to_owned() };
                return self.make_link(name);
            }
            Prompt::Link => read_pairing_link(typed),
            Prompt::Address => match typed.parse() {
                Ok(address) => {
                    self.asking = Some((Prompt::Code(address), String::new()));
                    return;
                }
                Err(_) => Err(ADDRESS_FAULT.to_owned()),
            },
            Prompt::Code(address) => PairingCode::read(typed)
                .map(|code| PairingLink { address, alternates: vec![], code })
                .map_err(str::to_owned),
            _ => return,
        };
        match parsed {
            Ok(link) => self.ask(Asked::InspectPairing { name: self.other_name(1), link }, asking),
            Err(why) => {
                self.said = Some((format!("Cannot read the invitation. {why}."), true));
                let kept = if matches!(prompt, Prompt::Address) && !is_pairing_link(typed) { typed } else { "" };
                self.asking = Some((prompt, kept.to_owned()));
            }
        }
    }

    fn other_name(&self, mut number: usize) -> String {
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

    fn offer_tailnet(&self) -> bool {
        self.reachable.as_ref().is_some_and(|here| here.by != Some(ReachableBy::Tailscale))
    }

    fn ask(&mut self, asked: Asked, asking: &mut impl Asking<Ticket = T>) {
        (self.listed_since_asked, self.reached_since_asked, self.refused) = (false, false, None);
        self.send(asked, asking);
    }

    fn member(&self, name: &str) -> Option<&Member> {
        self.group.as_ref()?.members.iter().find(|member| member.name == name)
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
        let Some(member) = self.shown_member() else { return Vec::new() };
        if self.origin == Origin::Connection {
            let mut rows = vec![Row::Switch(Switch::On)];
            if !member.off {
                rows.push(Row::Startup);
            }
            return rows;
        }
        // Members switched off here are absent from the machine picker.
        let mut rows = Vec::new();
        if member.off {
            rows.push(Row::Switch(Switch::On));
        }
        rows.push(Row::Switch(Switch::Access));
        if self.transfer_target().is_some() {
            rows.push(Row::TransferHub);
        }
        rows.push(Row::Switch(Switch::Remove));
        rows
    }

    fn rows_in_order(&self) -> Vec<Row> {
        if self.origin == Origin::Connection && self.opened == Some(Destination::Here) {
            let mut rows = vec![Row::Reachable];
            if self.reachable.as_ref().is_some_and(|here| here.lan.is_some()) {
                rows.push(Row::Lan);
            }
            rows.push(Row::Startup);
            rows.extend(self.phone_rows());
            return rows;
        }
        let Some(group) = &self.group else { return Vec::new() };
        match &self.opened {
            None => {
                let members = group.members.iter().map(|member| Destination::Member(member.name.clone()));
                [Destination::Here]
                    .into_iter()
                    .chain(members)
                    .chain([Destination::Add])
                    .map(Row::Open)
                    .chain(self.requests().map(|r| Row::Request(r.id)))
                    .chain([Row::MakeLink])
                    .chain(self.offer_tailnet().then_some(Row::Tailnet))
                    .chain((group.can_create_group && !self.lost).then_some(Row::CreateGroup))
                    .collect()
            }
            Some(Destination::Here) => {
                let mut rows = Vec::new();
                if self.invitation().is_some() {
                    rows.push(Row::CopyLink);
                }
                rows.extend(self.unused().map(|code| Row::Code(code.id)));
                rows.push(Row::Access);
                rows
            }
            Some(Destination::Member(_)) => self.member_rows().into_iter().chain(self.phone_rows()).collect(),
            Some(Destination::Add) => self.flow.rows(),
        }
    }

    /// The rows of the phones of the machine whose connection the page shows, once it has told of them.
    fn phone_rows(&self) -> Vec<Row> {
        let Some(phones) = self.phones().filter(|_| self.origin == Origin::Connection) else { return Vec::new() };
        let paired = phones.paired.iter().map(|phone| Row::Phone(phone.name.clone()));
        paired
            .chain(self.phone_invitation().map(|_| Row::CopyLink))
            .chain(self.phone_codes().map(|code| Row::Code(code.id)))
            .chain([Row::PairPhone])
            .collect()
    }

    /// The keys the page names now, but while it asks to confirm, when the app names the keys of its choices.
    pub fn hints(&self) -> Vec<Hint> {
        if self.asking.is_some() {
            return vec![
                Hint::control("enter", "next"),
                Hint::control("esc", "cancel"),
                Hint::control("ctrl+u", "clear"),
            ];
        }
        if self.opened == Some(Destination::Add) {
            return self.flow_hints();
        }
        let mut keys = Vec::new();
        if let Some(on) = &self.choosing {
            if !self.busy() && self.reachable.is_some() && self.chosen_now(on).as_ref() != Some(on) {
                let does = match (on, self.switch(&Mark::Choice(on.clone()))) {
                    (_, Some(true)) => "turn off",
                    (_, Some(false)) => "turn on",
                    (Choosing::Grant { .. }, None) => "choose",
                    (_, None) => "set",
                };
                keys.push(Hint::own("enter", does));
            }
            keys.extend(MOVE_KEYS.iter().cloned());
            return keys;
        }
        if !self.busy() && (self.group.is_some() || self.origin == Origin::Connection) {
            let action = match &self.cursor {
                Some(Row::CreateGroup) => Some("create group"),
                Some(Row::TransferHub) => Some("transfer hub"),
                Some(Row::Switch(Switch::Remove) | Row::Phone(_)) => Some("remove"),
                Some(Row::Switch(Switch::Access) | Row::Access) => self.can_set_access().then_some("choose"),
                Some(Row::Switch(Switch::On)) => {
                    Some(if self.shown_member().is_some_and(|member| member.off) { "switch on" } else { "switch off" })
                }
                Some(Row::Reachable) => self.reachable.as_ref().map(|_| "choose"),
                Some(Row::Startup) => match self.startup {
                    Some(Startup::Known { enabled, .. }) => Some(if enabled { "turn off" } else { "turn on" }),
                    Some(Startup::Failed(_)) => Some("retry"),
                    _ => None,
                },
                Some(Row::Tailnet) => Some("enable"),
                Some(Row::Request(_)) => Some("review"),
                Some(Row::Lan) => {
                    self.reachable.as_ref().and_then(|here| here.lan).map(|on| if on { "turn off" } else { "enable" })
                }
                Some(Row::CopyLink) => Some("copy link"),
                Some(Row::MakeLink | Row::PairPhone) => Some("create link"),
                Some(Row::Code(_)) => Some("revoke"),
                Some(Row::Open(_)) => Some("open"),
                _ => None,
            };
            keys.extend(action.map(|action| Hint::own("enter", action)));
            if self.origin != Origin::Connection {
                keys.extend([Hint::control("p", "paste link"), Hint::control("a", "named link")]);
            }
            keys.push(Hint::control("r", "refresh"));
        }
        keys.extend(MOVE_KEYS.iter().cloned());
        keys
    }

    /// What the page asks to be typed, and what has been, while it asks: the question and the answer so far.
    pub fn prompt(&self, fit: &dyn Fit) -> Option<(String, String)> {
        let (asking, typed) = self.asking.as_ref().filter(|(prompt, _)| !prompt.confirms())?;
        let question = match asking {
            Prompt::PeerName => "Name for the other machine  ".to_owned(),
            Prompt::InviteName => format!("Invite a machine [{}]  ", self.other_name(2)),
            Prompt::Link => "Pairing link  ".to_owned(),
            Prompt::Address => "Address and port  ".to_owned(),
            Prompt::Code(address) => format!("Pairing code from {address}: "),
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
            (None, true) if self.flow.pending.is_some() => None,
            (None, true) => Some(("Asking the daemon.".to_owned(), false)),
            (None, false) => None,
        }
    }

    /// The lines the page shows now, each name as `fit` shows it, with what `down` says of the link to a member
    /// that is down, by its name.
    pub fn lines(&self, fit: &dyn Fit, down: &dyn Fn(&str) -> Option<Disconnected>) -> Vec<Line> {
        let mut lines = Lines { fit, marked: self.marked(), drawn: Vec::new() };
        match (&self.group, &self.choosing, &self.opened) {
            (_, Some(on), _) => self.choice_lines(&mut lines, on),
            (_, None, Some(Destination::Here)) if self.origin == Origin::Connection => {
                self.local_connection(&mut lines);
            }
            (None, _, _) => lines.said("Asking the daemon which machines are in this machine's group.", 0),
            (Some(group), None, Some(Destination::Here)) => self.local_lines(&mut lines, group),
            (Some(group), None, Some(Destination::Add)) => self.flow_lines(&mut lines, group),
            (Some(_), None, Some(Destination::Member(name))) => match self.shown_member() {
                Some(member) => self.view_lines(&mut lines, member, down),
                None => lines.said(&format!("{} is no longer in this group.", fit.one_line(name)), 0),
            },
            (Some(group), None, None) => self.list_lines(&mut lines, group),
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
        for notice in group.trust.notices() {
            lines.said_in(&fit.one_line(&notice), 0, Tone::Warning);
        }
        let local_access = self.reachable.as_ref().map(|here| match (here.needs_access, joining(group)) {
            (true, true) => Cell::new("Local only", Tone::Muted),
            (true, false) => Cell::new("Choose access", Tone::Muted),
            (false, _) => access_cell(here.access, Tone::Muted),
        });
        let here = local_label(fit, group);
        lines.machine(Row::Open(Destination::Here), here, local_access, self.local_availability(group));
        for member in &group.members {
            lines.machine(
                Row::Open(Destination::Member(member.name.clone())),
                fit.one_line(&member.name),
                Some(access_cell(member.access, Tone::Muted)),
                Some(self.member_status(member)),
            );
        }
        lines.drawn.push(Line::Gap);
        let action = pairing_title(group);
        lines.action(Row::Open(Destination::Add), action);
        for request in self.requests() {
            let name = fit.one_line(&request.name);
            let left = lasting(request.expires - self.now);
            lines.action(Row::Request(request.id), &format!("Review Tailscale request from {name}"));
            lines.said(&format!("Request {} · expires in {left}", request.id), 4);
        }
        lines.action(Row::MakeLink, "Create pairing link");
        if self.offer_tailnet() {
            lines.action(Row::Tailnet, "Enable Tailscale pairing requests");
        }
        if group.can_create_group && !self.lost {
            lines.action(Row::CreateGroup, "Make this machine a hub");
        }
    }

    fn local_lines(&self, lines: &mut Lines, group: &MachinesListed) {
        let fit = lines.fit;
        let name = Cell::new(local_label(fit, group), Tone::Foreground);
        lines.drawn.push(Line::Heading { cells: vec![name], right: self.local_availability(group) });
        lines.drawn.push(Line::Gap);
        if let Some((_, code)) = self.invitation() {
            let address = self.reachable.as_ref().map_or(&[][..], |here| &here.listening[..]);
            lines.action(Row::CopyLink, "Copy pairing link");
            if address.is_empty() {
                lines.said_in("No address to share. Check the network and refresh.", 4, Tone::Warning);
            } else {
                lines.drawn.push(Line::Secret { text: pairing_link(address, code), code: false });
                if joining(group) {
                    lines.said("On the other machine, choose Form a group with another machine, or Add machine if it's already in a group.", 4);
                } else {
                    lines.said("On the other machine, choose Join an existing group.", 4);
                }
                let network = if self.reachable.as_ref().is_some_and(|here| here.lan == Some(false)) {
                    "Tailscale"
                } else {
                    "Local network"
                };
                lines.said(&format!("Select {network} and paste the link. Keep it private. It works once."), 4);
                lines.said(&format!("Manual entry · {}", addresses(address)), 4);
            }
            lines.drawn.push(Line::Secret { text: code.written(), code: true });
        }
        for listed in self.unused() {
            let name = fit.one_line(&listed.name);
            let left = lasting(listed.expires - self.now);
            lines.action(
                Row::Code(listed.id),
                &format!("Revoke link for {name} · {} · expires in {left}", listed.access.title()),
            );
        }
        if self.unused().next().is_some() {
            lines.drawn.push(Line::Gap);
        }
        let access = match &self.reachable {
            Some(Reachability { needs_access: true, .. }) if joining(group) => {
                vec![
                    Cell::new("Local only", Tone::Foreground),
                    Cell::new("Form or join a group to share work", Tone::Muted),
                ]
            }
            Some(Reachability { needs_access: true, .. }) => vec![Cell::new("Choose access", Tone::Foreground)],
            Some(Reachability { access, .. }) => access_cells(*access),
            None => vec![Cell::new("Waiting for the daemon", Tone::Muted)],
        };
        lines.setting(Row::Access, "Access", Width::Label, access);
    }

    fn local_connection(&self, lines: &mut Lines) {
        let group = self.group.as_ref();
        if self.lost {
            lines.said("Waiting for this machine's daemon.", 0);
        } else if let Some(group) = group {
            let links: Vec<_> = group
                .members
                .iter()
                .filter(|member| member.connected)
                .map(|member| lines.fit.one_line(&member.name))
                .collect();
            if !links.is_empty() {
                lines.said(&format!("Connected to {}", links.join(", ")), 0);
                lines.drawn.push(Line::Gap);
            }
        }
        match &self.reachable {
            Some(Reachability { by, listening, needs_access, .. }) => {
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
                if listening.is_empty() && (!*needs_access || group.is_some_and(|group| !group.members.is_empty())) {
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
            None => lines.setting(
                Row::Reachable,
                "Can be reached by",
                Width::Label,
                vec![Cell::new("Waiting for the daemon", Tone::Muted)],
            ),
        }
        if let Some(group) = group
            && !group.dialed_at.is_empty()
            && self.reachable.as_ref().is_some_and(|here| here.listening != group.dialed_at)
        {
            let value = addresses(&group.dialed_at);
            lines.drawn.push(Line::Detail { name: "Dialed by the group at".to_owned(), value });
        }
        self.startup_line(lines, Width::Label);
        if let Some(phones) = self.phones() {
            self.phone_lines(lines, phones);
        }
    }

    fn phones_heading(&self, lines: &mut Lines) {
        let does = if self.there().is_some() { PHONES_DO_THERE } else { PHONES_DO };
        lines.drawn.push(Line::Gap);
        let heading = vec![Cell::new("Phones", Tone::Foreground), Cell::new(does, Tone::Muted)];
        lines.drawn.push(Line::Heading { cells: heading, right: None });
    }

    /// A member's phones as it last told them, and else that it is asked, or why it could not be.
    fn their_phone_lines(&self, lines: &mut Lines) {
        let failed = self.theirs.failed.as_ref().map(|reason| lines.fit.reason(reason));
        match (self.phones(), failed) {
            (Some(phones), failed) => {
                self.phone_lines(lines, phones);
                if let Some(reason) = failed {
                    lines.said_in(&format!("These may have changed since. {reason}"), 4, Tone::Warning);
                }
            }
            (None, failed) => {
                self.phones_heading(lines);
                match failed {
                    Some(reason) => lines.said_in(&format!("Cannot read its phones. {reason}"), 4, Tone::Warning),
                    None => lines.said("Asking it for its phones.", 4),
                }
            }
        }
    }

    /// The phones paired with the machine, the code made here with what a phone reads of it, and the codes still
    /// good, in the order of the rows.
    fn phone_lines(&self, lines: &mut Lines, phones: &Phones) {
        let fit = lines.fit;
        self.phones_heading(lines);
        for phone in &phones.paired {
            let paired = Cell::new(format!("Paired {}", crate::amounts::clock(phone.paired)), Tone::Muted);
            lines.machine(Row::Phone(phone.name.clone()), fit.one_line(&phone.name), Some(paired), None);
        }
        if let Some(code) = self.phone_invitation() {
            let address = self.shared_at().unwrap_or(&[]);
            lines.action(Row::CopyLink, "Copy pairing link");
            if address.is_empty() {
                lines.said_in("No address to share. Check the network and refresh.", 4, Tone::Warning);
            } else {
                let link = code.phone_link(address);
                lines.drawn.extend(Qr::of(&link).map(Line::Qr));
                lines.drawn.push(Line::Secret { text: link, code: false });
                lines.said("Scan the code with the phone's camera, or open the link on the phone.", 4);
                lines.said("Keep it private. It works once.", 4);
            }
        }
        for listed in self.phone_codes() {
            let left = lasting(listed.expires - self.now);
            let phone = fit.one_line(&phone_named(listed));
            lines.action(Row::Code(listed.id), &format!("Revoke link for {phone} · expires in {left}"));
        }
        lines.action(Row::PairPhone, "Pair a phone");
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
            Choosing::Grant { name, .. } => {
                vec![Cell::new(format!("Access for {}", lines.fit.one_line(name)), Tone::Foreground)]
            }
            Choosing::Access(None, _) => vec![Cell::new("Access of this machine", Tone::Foreground)],
            Choosing::Access(Some(name), _) => vec![
                Cell::new(format!("Access of {}", lines.fit.one_line(name)), Tone::Foreground),
                Cell::new("decided by the hub", Tone::Muted),
            ],
        };
        lines.drawn.push(Line::Heading { cells: heading, right: None });
        if matches!(on, Choosing::Grant { .. }) {
            lines.said("Limited access does the work it is handed. Full access opens the group's conversations, files and terminals.", 0);
        }
        if matches!(on, Choosing::Access(None, _))
            && self.reachable.as_ref().is_some_and(|here| here.needs_access && here.by.is_none())
        {
            lines.said("Setup enables listening on Tailscale if installed. Each device needs your approval.", 0);
        }
        lines.drawn.push(Line::Gap);
        let now = self.chosen_now(on);
        let mut switches = false;
        for choice in self.among(on) {
            let mark = Mark::Choice(choice.clone());
            let (title, means) = match &choice {
                Choosing::Reach(by) => (reachable_by(*by), lets_in(*by)),
                Choosing::Access(_, row) | Choosing::Grant { on: row, .. } => (row.title(), row.means()),
            };
            match self.switch(&mark) {
                Some(enabled) => {
                    if !std::mem::replace(&mut switches, true) {
                        work_heading(lines, matches!(on, Choosing::Grant { .. }));
                    }
                    lines.drawn.push(work_switch(mark, *on == choice, title, enabled));
                }
                None => lines.drawn.push(Line::Value {
                    chosen: *on == choice,
                    in_force: now.as_ref() == Some(&choice),
                    name: title.to_owned(),
                    mark,
                }),
            }
            lines.said(means, 6);
            if let Some((_, reason)) = self.refused.as_ref().filter(|(refused, _)| *refused == choice) {
                lines.said_in(&format!("Cannot set it: {reason}"), 6, Tone::Error);
            }
        }
    }

    fn view_lines(&self, lines: &mut Lines, member: &Member, down: &dyn Fn(&str) -> Option<Disconnected>) {
        let fit = lines.fit;
        let name = fit.one_line(&member.name);
        lines.drawn.push(Line::Heading {
            cells: vec![Cell::new(name.clone(), Tone::Foreground), access_cell(member.access, Tone::Muted)],
            right: Some(self.member_status(member)),
        });
        if self.origin == Origin::Connection {
            self.remote_connection(lines, member, down);
        } else {
            lines.drawn.push(Line::Gap);
        }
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
                        false => ("No", "Switch on here to manage this machine"),
                    };
                    ("Link to this machine", Some(value), means)
                }
                Switch::Access => {
                    let means = self.access_blocked().unwrap_or_else(|| works(member.access));
                    ("Access", Some(member.access.title()), means)
                }
                Switch::Remove => ("Remove from the group", None, "for every machine in the group"),
            };
            let mut cells: Vec<Cell> = value.map(|value| Cell::new(value, Tone::Foreground)).into_iter().collect();
            cells.push(Cell::new(means, Tone::Muted));
            lines.setting(Row::Switch(switch), title, Width::Switch, cells);
        }
        if self.origin == Origin::Connection && !member.off && !self.lost {
            self.their_phone_lines(lines);
        }
    }

    fn remote_connection(&self, lines: &mut Lines, member: &Member, down: &dyn Fn(&str) -> Option<Disconnected>) {
        let fit = lines.fit;
        let name = fit.one_line(&member.name);
        let reached = member.can_be_dialed();
        let disconnected = down(&member.name).filter(|_| reached && !member.off && !self.lost);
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
            let reason = fit.reason(&disconnected.reason);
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
    }

    /// How the switch a line marks stands, for a line that is one. Only confirmed values can be drawn as switches,
    /// but for the work switches of access that nothing holds yet. A pending startup change keeps its progress label.
    pub fn switch(&self, mark: &Mark) -> Option<bool> {
        match mark {
            Mark::Row(Row::Lan) => self.reachable.as_ref()?.lan,
            Mark::Row(Row::Startup) => match &self.startup {
                Some(Startup::Known { enabled, .. }) => Some(*enabled),
                _ => None,
            },
            Mark::Row(Row::Switch(Switch::On)) => Some(is_on(self.shown_member()?, Switch::On)),
            Mark::Row(Row::UseAs(row)) => row.switch(self.flow.work()?),
            Mark::Choice(Choosing::Access(machine, row)) => {
                row.switch(self.access_in_force(machine.as_deref())?.work())
            }
            Mark::Choice(Choosing::Grant { work, on, .. }) => on.switch(*work),
            _ => None,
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
            lines.said(&lines.fit.reason(reason), 4);
        }
    }

    fn request_startup(&mut self, enabled: Option<bool>, asking: &mut impl Asking<Ticket = T>) {
        if self.origin != Origin::Connection || self.lost {
            return;
        }
        let machine = match &self.opened {
            Some(Destination::Here) => None,
            Some(Destination::Member(name)) if self.member(name).is_some_and(|member| !member.off) => {
                Some(name.clone())
            }
            _ => return,
        };
        let ticket = asking.startup(machine, enabled);
        self.startup = Some(Startup::Pending(ticket, enabled.is_some()));
    }

    fn member_status(&self, member: &Member) -> Cell {
        if member.off {
            return Cell::new("Off here", Tone::Muted);
        }
        self.availability(member.availability())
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

fn can_transfer(group: &MachinesListed, member: &Member) -> bool {
    group.is_hub && !member.off && member.access.has_full_access() && member.can_be_dialed()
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

/// What a phone paired with a machine does, said beside the heading over its phones: this machine's, and a member's.
const PHONES_DO: &str = "read and start threads here, and change no settings";
const PHONES_DO_THERE: &str = "read and start threads there, and change no settings";

const MACHINE_LINK_NEXT: &str = "Paste it on your other machine.";
const PHONE_LINK_NEXT: &str = "Open it on the phone.";

/// The phone a code is for, which has no name until it pairs where the code gave it none.
fn phone_named(code: &PhoneCode) -> String {
    code.name.clone().unwrap_or_else(|| "a phone".to_owned())
}

fn addresses(addresses: &[SocketAddr]) -> String {
    addresses.iter().map(SocketAddr::to_string).collect::<Vec<_>>().join(", ")
}

/// What runs on a machine with that access, said beside it.
fn works(access: MachineAccess) -> &'static str {
    match access {
        MachineAccess::Limited => "does the work it is handed",
        MachineAccess::Full(work) => work.said(),
    }
}

/// A machine's access with what runs on it, and the same in fewer words where the whole does not fit.
fn access_cell(access: MachineAccess, tone: Tone) -> Cell {
    let shorter = match access {
        MachineAccess::Limited => "Limited".to_owned(),
        MachineAccess::Full(work) => format!("Full · {}", work.said()),
    };
    Cell { text: access.described(), tone, shorter: Some(shorter) }
}

/// A machine's access, then what runs on it.
fn access_cells(access: MachineAccess) -> Vec<Cell> {
    vec![Cell::new(access.title(), Tone::Foreground), Cell::new(works(access), Tone::Muted)]
}

/// Over the two work switches, which are set apart from the choice of access they belong to.
fn work_heading(lines: &mut Lines, granting: bool) {
    let with = if granting { "used with full access" } else { "what runs on the machine itself" };
    lines.drawn.push(Line::Gap);
    let cells = vec![Cell::new("Work switches", Tone::Foreground), Cell::new(with, Tone::Muted)];
    lines.drawn.push(Line::Heading { cells, right: None });
}

fn work_switch(mark: Mark, chosen: bool, name: &str, enabled: bool) -> Line {
    let state = Cell::new(if enabled { "On" } else { "Off" }, Tone::Foreground);
    Line::Setting { mark, chosen, name: name.to_owned(), width: Width::Work, cells: vec![state] }
}

fn reachable_by(by: ReachableBy) -> &'static str {
    match by {
        ReachableBy::Code => "Machines paired by code",
        ReachableBy::Tailscale => "Approved Tailscale devices and machines paired by code",
    }
}

fn reachable_by_shortly(by: ReachableBy) -> &'static str {
    match by {
        ReachableBy::Tailscale => "Tailscale with approval, or by code",
        by => reachable_by(by),
    }
}

fn lets_in(by: ReachableBy) -> &'static str {
    match by {
        ReachableBy::Code => "A machine that pairs with a code made here, and the other members of its group.",
        ReachableBy::Tailscale => "Use a code or approve individual requests from devices on your Tailscale account.",
    }
}

/// Whether enter on the switch takes something away, which is confirmed first.
fn is_on(member: &Member, switch: Switch) -> bool {
    match switch {
        Switch::On => !member.off,
        Switch::Access => false,
        Switch::Remove => true,
    }
}
