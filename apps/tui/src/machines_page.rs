//! What the page shows is what this machine's daemon last told, never what the page asked. A machine held as
//! `Option<String>` is a member by the daemon's name for it, or this machine where `None`. Remove from the group
//! removes the machine for every member, where T3 Code's "Remove from this device" removes it for one device alone,
//! since here every member holds the one group.

use crate::click::{Clicks, PointerAction, RowClick};
use crate::confirm::Confirm;
use crate::dialog;
use crate::dialogs::{Dialog, DialogOpen, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Ask, Context, Feature, Model, apart_said};
use crate::fit::{columns, cut_end, one_line, printable_line, shown_reason, wrapped};
use crate::frame::Room;
use crate::keys_line::KeysLine;
use crate::machines::{
    self, ADDRESS_FAULT, NOT_ASKED, answered, clock, is_pairing_link, lasting, pairing_link, read_pairing_link,
};
use crate::settings::Section;
use crate::window::Window;
use lithium_client::daemons::{Daemons, MachinesListed, Reachability, Ticket};
use lithium_client::data::{
    Availability, HubAction, MachineKind, Member, PairingCode, ReachableBy, ReleaseAction, ReleaseStatus,
    TailnetDevice, UnusedCode,
};
use lithium_client::keys::{Command, DialogKind, Hint};
use lithium_client::link::{Disconnected, Outage};
use lithium_client::machine::Machine;
use lithium_client::response::Response;
use lithium_client::response::machines::MachinesResponse;
use lithium_client::revision::Revision;
use opentui::input::{KeyCode, KeyEvent, KeyEventKind, Modifiers};
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::net::{IpAddr, SocketAddr};

#[derive(Debug, PartialEq, Eq)]
pub enum MachinesPageChoice {
    Back,
    Updates,
    Startup(bool),
    Providers(String),
    /// Sent by the page through its context, its answer awaited under the ticket it is sent with.
    Ask(Asked),
}

/// What the page asks of the group, by which it reads the answer. A machine held as `Option<String>` is as above.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
    Refresh,
    Devices,
    Allow(String),
    Pair { name: String, address: SocketAddr, code: PairingCode },
    PairTailnet(String),
    CreateGroup,
    TransferHub(String),
    Forget(String),
    Switch { name: String, on: bool },
    SetReachability(ReachableBy),
    SetKind { machine: Option<String>, kind: MachineKind },
    Revoke(u64),
}

impl Asked {
    fn send(self, daemons: &Daemons) -> Ticket {
        match self {
            Asked::Refresh => daemons.refresh_machines(),
            Asked::Devices => daemons.list_tailnet(),
            Asked::Allow(name) => daemons.make_pairing_code(name),
            Asked::Pair { name, address, code } => daemons.pair_machine(name, address, code),
            Asked::PairTailnet(device) => daemons.pair_tailnet_device(device, None, None),
            Asked::CreateGroup => daemons.hub(HubAction::Create),
            Asked::TransferHub(name) => daemons.hub(HubAction::Move { name }),
            Asked::Forget(name) => daemons.forget_machine(name),
            Asked::Switch { name, on } => daemons.switch_machine(name, on),
            Asked::SetReachability(by) => daemons.set_reachability(by),
            Asked::SetKind { machine, kind } => daemons.set_kind(machine, kind),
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

#[derive(Clone, Debug, PartialEq, Eq)]
enum Destination {
    Here,
    /// The daemon's name for it, which no other member has there and which never changes.
    Member(String),
    Add,
}

/// By what it shows, so the cursor stays on it however the lists change around it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    CreateGroup,
    TransferHub,
    Open(Destination),
    Kind,
    Reachable,
    Startup,
    Code(u64),
    Switch(Switch),
    ByCode,
    /// By its first tailnet address, which is its own where its name need not be.
    Device(IpAddr),
}

#[derive(Clone, PartialEq)]
enum Mark {
    Row(Row),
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

const REACHES: [ReachableBy; 2] = [ReachableBy::Code, ReachableBy::Tailscale];

const KINDS: [MachineKind; 3] = [MachineKind::Controller, MachineKind::Worker, MachineKind::Both];

const LABEL: usize = "Dialed by the group at".len();

#[derive(Clone, Debug)]
enum MachinesPrompt {
    Address,
    Code(SocketAddr),
    Name(SocketAddr, PairingCode),
    Allowed,
    CreateGroup,
    TransferHub(String),
    TurnOff(Switch, Asked),
    /// Of this machine, or of a member by its name.
    Controller(Option<String>),
    Startup(bool),
    Revoke(u64, String),
}

impl MachinesPrompt {
    /// Whether it is a question to confirm, where the others take what is typed.
    fn confirms(&self) -> bool {
        matches!(
            self,
            Self::CreateGroup
                | Self::TransferHub(_)
                | Self::TurnOff(..)
                | Self::Controller(_)
                | Self::Startup(_)
                | Self::Revoke(..)
        )
    }
}

/// The daemon keeps what the code is for and when it runs out; the page alone holds what it reads.
struct Code {
    id: u64,
    code: PairingCode,
}

enum Startup {
    Pending(Ticket, bool),
    Known { enabled: bool, uses_linger: bool },
    Failed(String),
}

pub struct MachinesPage {
    pub view: View,
    title: Text,
    rows: View,
    notice: Text,
    prompt: Text,
    keys: Text,
    pub named: KeysLine,
    group: Option<MachinesListed>,
    /// What the daemon keeps in memory alone, its codes and the links that stand, is then not known.
    lost: bool,
    /// Seconds since the Unix epoch, as of the last draw.
    now: u64,
    /// All from the one message that carries them, so what is shown of this machine never disagrees.
    reachable: Option<Reachability>,
    opened: Option<Destination>,
    from_settings: bool,
    release: Option<ReleaseStatus>,
    reading_release: Option<Ticket>,
    startup: Option<Startup>,
    tailnet: Option<Result<Vec<TailnetDevice>, String>>,
    /// Waits apart from `waiting`, as Tailscale may be slow to answer and nothing else on the page waits on it.
    listing: Option<Ticket>,
    cursor: Option<Row>,
    window: Window<Mark>,
    choosing: Option<Choosing>,
    pairing: Option<Asked>,
    refused: Option<(Choosing, String)>,
    asking: Option<(MachinesPrompt, String)>,
    choice: Confirm,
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

const MOVE_KEYS: &[Hint] = &[Hint::own("esc", "back"), Hint::own("↑↓", "move")];

const PAGE_KEYS: &[Hint] = &[
    Hint::own("p", "pair by code"),
    Hint::own("a", "make a code"),
    Hint::own("r", "refresh"),
    Hint::own("u", "updates"),
];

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
            group: None,
            lost: false,
            now: 0,
            reachable: None,
            tailnet: None,
            listing: None,
            cursor: None,
            opened: None,
            from_settings: false,
            release: None,
            reading_release: None,
            startup: None,
            choosing: None,
            pairing: None,
            refused: None,
            asking: None,
            choice: Confirm::new("Cancel", "Remove"),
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

    pub fn open(&mut self, pairing: bool, cx: &mut dyn Context) {
        self.from_settings = !pairing;
        (self.asking, self.code, self.said, self.tailnet, self.opened) = (None, None, None, None, None);
        (self.choosing, self.refused, self.pairing) = (None, None, None);
        self.startup = None;
        self.release = None;
        if pairing {
            self.show_devices();
            self.send(Asked::Devices, cx);
        } else {
            self.cursor = self.group.as_ref().map(initial_row);
            self.send(Asked::Refresh, cx);
        }
        cx.cover(DialogKind::Machines);
    }

    fn show_devices(&mut self) {
        self.opened = Some(Destination::Add);
        self.tailnet = None;
        self.cursor = None;
    }

    /// A question about a member goes once anything of it the view switches changes, so what is confirmed is always
    /// asked of the member as it shows.
    fn listed(&mut self, group: MachinesListed) {
        self.code.take_if(|made| !group.codes.iter().any(|code| code.id == made.id));
        let listed = |name: &str| group.members.iter().find(|member| member.name == name);
        let changed = match &self.asking {
            Some((MachinesPrompt::CreateGroup, _)) => !group.can_create_group,
            Some((MachinesPrompt::TransferHub(name), _)) => {
                !listed(name).is_some_and(|member| can_transfer(&group, member))
                    || self.group.as_ref().is_some_and(|before| before.member_names != group.member_names)
            }
            _ => false,
        };
        if changed {
            self.asking = None;
            self.said = Some(("The group changed. Review it before trying again.".into(), true));
        }
        if let (Some((MachinesPrompt::TurnOff(..) | MachinesPrompt::Startup(_), _)), Some(Destination::Member(name))) =
            (&self.asking, &self.opened)
        {
            let unchanged = |(now, before): (&Member, &Member)| now.off == before.off;
            if !listed(name).zip(self.member(name)).is_some_and(unchanged) {
                self.asking = None;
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

    fn send(&mut self, asked: Asked, cx: &mut dyn Context) {
        if self.opened == Some(Destination::Add)
            && (asked == Asked::Refresh || asked == Asked::Devices && self.tailnet.is_none())
        {
            let ticket = cx.daemons().manage_release(None, ReleaseAction::Status);
            cx.hear(ticket);
            self.reading_release = Some(ticket);
        }
        let ticket = asked.clone().send(cx.daemons());
        cx.hear(ticket);
        match asked {
            Asked::Refresh | Asked::Devices => self.listing = Some(ticket),
            asked => self.waiting = Some((ticket, asked)),
        }
    }

    pub fn reached(&mut self, reachable: Reachability) {
        self.reachable = Some(reachable);
        (self.reached_since_asked, self.settling) = (true, false);
    }

    pub fn daemon_lost(&mut self) {
        self.code = None;
        self.tailnet = None;
        self.listing = None;
        self.release = None;
        self.reading_release = None;
        self.startup = None;
        self.pairing = None;
        (self.reachable, self.choosing, self.refused) = (None, None, None);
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

    fn answered(&mut self, app: &App, ticket: Ticket, response: Response, cx: &mut dyn Context) {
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
            self.keeping_cursor(|page| page.tailnet = Some(listed));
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
                    if let Some(pairing) = self.pairing.take() {
                        self.choosing = None;
                        self.send(pairing, cx);
                        return;
                    }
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
            self.back();
            self.cursor = Some(Row::Open(Destination::Member(name.clone())));
        }
        let failed = |doing: &str, reason: &str| (format!("Cannot {doing}: {}", shown_reason(app, reason)), true);
        let doing = match &asked {
            Asked::CreateGroup => "create a group",
            Asked::TransferHub(_) => "transfer the hub",
            Asked::Allow(_) => "make a code",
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
                Some((one_line(app, &summary), false))
            }
            (Asked::Allow(_), Ok(MachinesResponse::Code { id, code, .. })) => {
                self.code = Some(Code { id, code });
                self.opened = Some(Destination::Here);
                self.cursor = Some(Row::Code(id));
                None
            }
            (Asked::Switch { name, on }, Ok(MachinesResponse::Switched { told, not_told })) => {
                self.startup = None;
                self.settling = !self.listed_since_asked;
                Some((machines::switched(&name, on, told, not_told), false))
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
        // A code can arrive before its listing. Keep the cursor on it until the listing catches up.
        if self.unused().any(|code| code.expires <= now) {
            self.keeping_cursor(|page| page.now = now);
        } else {
            self.now = now;
        }
        if let Some(group) = &self.group {
            self.code.take_if(|made| group.codes.iter().any(|code| code.id == made.id && code.expires <= now));
        }
        if let Some((MachinesPrompt::Revoke(id, _), _)) = &self.asking
            && !self.unused().any(|code| code.id == *id)
        {
            self.asking = None;
        }
    }

    fn unused(&self) -> impl Iterator<Item = &UnusedCode> {
        self.group.iter().flat_map(|group| &group.codes).filter(|code| !self.lost && code.expires > self.now)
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
        let rows = self.rows_in_order();
        let at = self.cursor.as_ref().and_then(|cursor| rows.iter().position(|row| row == cursor)).unwrap_or(0);
        match () {
            () if key.matches("escape") => return self.back(),
            () if key.matches("up") => self.cursor = rows.get(at.saturating_sub(1)).cloned(),
            () if key.matches("down") => self.cursor = rows.get((at + 1).min(rows.len().saturating_sub(1))).cloned(),
            () if key.kind == KeyEventKind::Repeat => {}
            () if key.matches("r") => {
                if !matches!(self.startup, Some(Startup::Pending(..))) {
                    self.startup = None;
                }
                return Some(MachinesPageChoice::Ask(Asked::Refresh));
            }
            () if self.busy() => {}
            () if key.matches("u") => return Some(MachinesPageChoice::Updates),
            () if key.matches("e")
                && let Some(member) = self.provider_host() =>
            {
                return Some(MachinesPageChoice::Providers(member.name.clone()));
            }
            () if key.matches("p") || key.matches("a") => {
                if matches!(self.opened, Some(Destination::Member(_))) {
                    self.back();
                }
                let prompt = if key.matches("p") { MachinesPrompt::Address } else { MachinesPrompt::Allowed };
                self.asking = Some((prompt, String::new()));
            }
            () if key.matches("enter") => match self.cursor.clone() {
                Some(Row::CreateGroup) if !self.lost && self.group.as_ref()?.can_create_group => {
                    if self.reachable.as_ref()?.listening.is_empty() {
                        self.opened = Some(Destination::Here);
                        self.cursor = Some(Row::Reachable);
                        let reason = "A hub must accept connections. Choose how this machine can be reached, then go back to create the group.";
                        self.said = Some((reason.into(), false));
                    } else {
                        self.confirm(MachinesPrompt::CreateGroup, "Create group");
                    }
                }
                Some(Row::TransferHub) => {
                    let name = self.transfer_target()?.name.clone();
                    self.confirm(MachinesPrompt::TransferHub(name), "Transfer hub");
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
                        self.confirm(MachinesPrompt::Revoke(id, name), "Revoke");
                    }
                }
                Some(Row::Startup) => match self.startup {
                    Some(Startup::Known { enabled, uses_linger }) => {
                        if (enabled && self.shown_member().is_some()) || (!enabled && uses_linger) {
                            self.confirm(
                                MachinesPrompt::Startup(!enabled),
                                if enabled { "Disable startup" } else { "Enable startup" },
                            );
                        } else {
                            return Some(MachinesPageChoice::Startup(!enabled));
                        }
                    }
                    Some(Startup::Failed(_)) => self.startup = None,
                    _ => {}
                },
                Some(Row::Switch(switch)) => return self.turn(switch),
                Some(Row::Open(Destination::Add)) => {
                    self.show_devices();
                    return Some(MachinesPageChoice::Ask(Asked::Devices));
                }
                Some(Row::Open(destination)) => {
                    self.opened = Some(destination);
                    self.cursor = self.rows_in_order().into_iter().next();
                }
                Some(Row::ByCode) => self.asking = Some((MachinesPrompt::Address, String::new())),
                Some(Row::Device(address)) => {
                    let device = address.to_string();
                    return self.pair(Asked::PairTailnet(device));
                }
                _ => {}
            },
            () => {}
        }
        None
    }

    fn marked(&self) -> Option<Mark> {
        self.choosing.clone().map(Mark::Choice).or_else(|| self.cursor.clone().map(Mark::Row))
    }

    fn back(&mut self) -> Option<MachinesPageChoice> {
        let Some(destination) = self.opened.take() else { return Some(MachinesPageChoice::Back) };
        self.startup = None;
        self.asking = None;
        self.cursor = Some(Row::Open(destination));
        None
    }

    fn choice_key(&mut self, key: &KeyEvent) -> Option<MachinesPageChoice> {
        let on = self.choosing.clone()?;
        let among = on.among();
        let at = among.iter().position(|each| *each == on).unwrap_or(0);
        match () {
            () if key.matches("escape") => (self.choosing, self.refused, self.pairing) = (None, None, None),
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
            Choosing::Kind(None, _) => {
                let here = self.reachable.as_ref()?;
                (!here.needs_kind).then_some(Choosing::Kind(None, here.kind))
            }
            Choosing::Kind(Some(name), _) => Some(Choosing::Kind(Some(name.clone()), self.member(name)?.kind)),
        }
    }

    fn choose(&mut self, on: Choosing) -> Option<MachinesPageChoice> {
        self.reachable.as_ref()?;
        if self.chosen_now(&on).as_ref() == Some(&on) {
            return None;
        }
        match on {
            Choosing::Reach(by) => Some(self.ask(Asked::SetReachability(by))),
            Choosing::Kind(machine, MachineKind::Controller)
                if machine.is_some() || self.group.as_ref().is_some_and(|group| !group.members.is_empty()) =>
            {
                self.confirm(MachinesPrompt::Controller(machine), "Make controller");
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
            self.confirm(
                MachinesPrompt::TurnOff(switch, request),
                if matches!(switch, Switch::Remove) { "Remove" } else { "Switch off" },
            );
            return None;
        }
        Some(self.ask(request))
    }

    fn confirm(&mut self, prompt: MachinesPrompt, label: &'static str) {
        self.choice = Confirm::new("Cancel", label);
        self.asking = Some((prompt, String::new()));
    }

    fn typed(&mut self, key: &KeyEvent) -> Option<MachinesPageChoice> {
        let (asking, typed) = self.asking.as_mut()?;
        if asking.confirms() {
            if self.choice.key(key)? == 0 {
                self.asking = None;
                return None;
            }
            let confirmed = match self.asking.take()?.0 {
                MachinesPrompt::CreateGroup => Asked::CreateGroup,
                MachinesPrompt::TransferHub(name) => Asked::TransferHub(name),
                MachinesPrompt::Startup(on) => return Some(MachinesPageChoice::Startup(on)),
                MachinesPrompt::TurnOff(_, off) => off,
                MachinesPrompt::Controller(machine) => Asked::SetKind { machine, kind: MachineKind::Controller },
                MachinesPrompt::Revoke(id, _) => Asked::Revoke(id),
                _ => unreachable!("only a confirmation"),
            };
            return Some(self.ask(confirmed));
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
                        return self.pair(Asked::Pair { name: typed.to_owned(), address, code });
                    }
                    MachinesPrompt::Allowed => {
                        return self.pair(Asked::Allow(typed.to_owned()));
                    }
                    MachinesPrompt::CreateGroup
                    | MachinesPrompt::TransferHub(_)
                    | MachinesPrompt::TurnOff(..)
                    | MachinesPrompt::Controller(_)
                    | MachinesPrompt::Startup(_)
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

    fn pair(&mut self, asked: Asked) -> Option<MachinesPageChoice> {
        let here = self.reachable.as_ref()?;
        if !here.needs_kind {
            return Some(self.ask(asked));
        }
        let kind = if matches!(asked, Asked::Allow(_)) { MachineKind::Worker } else { MachineKind::Controller };
        self.pairing = Some(asked);
        self.choosing = Some(Choosing::Kind(None, kind));
        None
    }

    fn ask(&mut self, asked: Asked) -> MachinesPageChoice {
        (self.listed_since_asked, self.reached_since_asked, self.refused) = (false, false, None);
        MachinesPageChoice::Ask(asked)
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
                let codes = self.unused().map(|code| Row::Code(code.id));
                [Row::Kind, Row::Reachable, Row::Startup].into_iter().chain(codes).collect()
            }
            Some(Destination::Member(_)) => self.member_rows(),
            Some(Destination::Add) => {
                let Some(available) = &self.tailnet else { return Vec::new() };
                let devices = available
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|device| device.addresses.first().copied().map(Row::Device));
                devices.chain([Row::ByCode]).collect()
            }
        }
    }

    fn keys_now(&self) -> Vec<Hint> {
        if let Some((asking, _)) = &self.asking {
            let enter = match asking {
                MachinesPrompt::Name(..) => "pair",
                MachinesPrompt::Allowed => "make the code",
                _ => "next",
            };
            return vec![Hint::own("enter", enter), Hint::own("esc", "cancel"), Hint::own("ctrl+u", "clear")];
        }
        let mut keys = Vec::new();
        if let Some(on) = &self.choosing {
            if !self.busy() && self.reachable.is_some() && self.chosen_now(on).as_ref() != Some(on) {
                keys.push(Hint::own("enter", if self.pairing.is_some() { "set and pair" } else { "set" }));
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

    fn asked(&self, app: &App) -> Option<String> {
        let (asking, typed) = self.asking.as_ref()?;
        let question = match asking {
            MachinesPrompt::Address => "Pairing link or address (IP:port): ".to_owned(),
            MachinesPrompt::Code(address) => format!("Pairing code from {address}: "),
            MachinesPrompt::Name(address, _) => format!("Name for the machine at {address}: "),
            MachinesPrompt::Allowed => "Name for the machine joining with this code: ".to_owned(),
            MachinesPrompt::CreateGroup => {
                let question = "Create a group with this machine as its hub? It will manage membership, shared settings and projects.";
                return Some(question.into());
            }
            MachinesPrompt::TransferHub(name) => {
                let name = one_line(app, name);
                return Some(format!(
                    "Transfer the hub to {name}? Changes to membership, shared settings and projects pause until {name} takes over. Threads stay on their current machines."
                ));
            }
            MachinesPrompt::Startup(on) => {
                let name =
                    self.shown_member().map_or_else(|| "this machine".into(), |member| one_line(app, &member.name));
                return Some(if *on {
                    format!(
                        "Start Lithium at login on {name}? Linux user lingering lets all services for this account keep running after logout."
                    )
                } else {
                    format!(
                        "Turn off startup at login on {name}? After reboot you may need to start lithiumd on {name} before you can reconnect."
                    )
                });
            }
            MachinesPrompt::Controller(machine) => {
                let name = machine.as_ref().map_or_else(|| "this machine".into(), |name| one_line(app, name));
                return Some(format!(
                    "Make {name} a controller? Its projects become inactive and queued turns wait until it can run work again. Active turns can finish."
                ));
            }
            MachinesPrompt::Revoke(id, name) => {
                let name = one_line(app, name);
                return Some(format!("Revoke code {id} for {name}? No machine can pair with it then."));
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
            true => self.choice.draw(
                app,
                &self.named,
                usize::from(width),
                usize::from(height).saturating_sub(1 + asked.len() + noticed.len()),
            ),
            false => self.named.row(app, self.keys_now(), usize::from(width)),
        };
        self.keys.set_text(named);
        let mut lines = Lines { app, theme, inside, drawn: Vec::new(), kept: None, rows: Vec::new() };
        match (&self.group, &self.choosing, &self.opened) {
            (None, _, _) => lines.said("Asking the daemon which machines are in this machine's group.", 0),
            (_, Some(on), _) => self.choice_lines(&mut lines, on),
            (Some(group), None, Some(Destination::Here)) => self.local_lines(&mut lines, group),
            (Some(group), None, Some(Destination::Add)) => self.device_lines(&mut lines, group),
            (Some(group), None, _) => match self.shown_member() {
                Some(member) => self.view_lines(&mut lines, member, &down),
                None => self.list_lines(&mut lines, group),
            },
        }
        self.rows.clear();
        let room = usize::from(height).saturating_sub(1 + self.named.rows() + asked.len() + noticed.len());
        let shown = self.window.show(lines.drawn.len(), room, self.marked().zip(lines.kept));
        for line in &lines.drawn[shown] {
            self.rows.add(line);
        }
        for (mark, row) in lines.rows {
            self.window.row(&row, mark);
        }
    }

    fn local_availability(&self, theme: Theme, group: &MachinesListed) -> Option<Part> {
        if group.members.is_empty() {
            return None;
        }
        let connected = group.members.iter().any(|member| member.connected);
        Some(self.availability(theme, if connected { Availability::Online } else { Availability::Offline }))
    }

    fn list_lines(&self, lines: &mut Lines, group: &MachinesListed) {
        if joining(group) {
            lines.said("This machine hasn’t joined a group yet.", 0);
        } else if !group.hub.is_empty() {
            lines.text(&format!("Hub · {}", one_line(lines.app, &group.hub)));
        }
        let app = lines.app;
        let local_kind = self.reachable.as_ref().map(|here| match (here.needs_kind, joining(group)) {
            (true, true) => "Local only",
            (true, false) => "Choose a kind",
            (false, _) => kind_title(here.kind),
        });
        let kinds = group.members.iter().map(|member| kind_title(member.kind));
        let widest = kinds.chain(local_kind).map(str::len).max().unwrap_or_default();
        let room = lines.inside.saturating_sub(4);
        let minimum = if group.local_name.is_some() { LOCAL_SUFFIX.len() + 2 } else { machines::THIS_MACHINE.len() };
        let show_status = !group.members.is_empty() && room >= minimum + 3 + "Unknown".len();
        let room = if show_status { room - 3 - "Unknown".len() } else { room };
        let show_kind = room >= minimum + 3 + widest;
        let room = if show_kind { room - 3 - widest } else { room };
        let here = local_label(app, group, room);
        let width = group
            .members
            .iter()
            .map(|member| columns(app, &one_line(app, &member.name)))
            .fold(columns(app, &here), usize::max)
            .min(room);
        let theme = lines.theme;
        let mut machine = |destination, name: &str, kind: Option<&str>, status: Option<Part>| {
            let row = Row::Open(destination);
            let chosen = self.cursor.as_ref() == Some(&row);
            let mut parts = vec![(pad(app, &cut_end(app, name, width), width), None)];
            if let Some(kind) = kind.filter(|_| show_kind) {
                parts.push((kind.to_owned(), Some(theme.muted)));
            }
            lines.add(Some(chosen), &parts, status.filter(|_| show_status));
            lines.on(Mark::Row(row));
        };
        machine(Destination::Here, &here, local_kind, self.local_availability(theme, group));
        for member in &group.members {
            machine(
                Destination::Member(member.name.clone()),
                &one_line(app, &member.name),
                Some(kind_title(member.kind)),
                Some(self.availability(theme, member.availability())),
            );
        }
        lines.text("");
        let action = if joining(group) { "Join a group" } else { "+ Add machine" };
        let row = Row::Open(Destination::Add);
        lines.add(Some(self.cursor.as_ref() == Some(&row)), &[(action.to_owned(), None)], None);
        lines.on(Mark::Row(row));
        if group.can_create_group && !self.lost {
            lines.add(Some(self.cursor == Some(Row::CreateGroup)), &[("Create a group".into(), None)], None);
            lines.on(Mark::Row(Row::CreateGroup));
        }
    }

    fn local_lines(&self, lines: &mut Lines, group: &MachinesListed) {
        let (app, muted) = (lines.app, Some(lines.theme.muted));
        let members = &group.members;
        let status = self.local_availability(lines.theme, group);
        let name = local_label(app, group, lines.inside.saturating_sub(3 + "Unknown".len()));
        lines.add(None, &[(name, None)], status);
        if self.lost {
            lines.said("Waiting for this machine's daemon.", 0);
        } else {
            let links: Vec<_> =
                members.iter().filter(|member| member.connected).map(|member| one_line(app, &member.name)).collect();
            if !links.is_empty() {
                lines.said(&format!("Connected to {}", links.join(", ")), 0);
            }
        }
        lines.text("");
        let untold = || ("not yet told by the daemon".to_owned(), muted);
        let chosen = Some(self.cursor == Some(Row::Kind));
        let label = pad(app, "Kind", LABEL);
        match &self.reachable {
            Some(Reachability { needs_kind: true, .. }) => {
                let mut parts = vec![(label, None)];
                if joining(group) {
                    parts.extend([("Local only".to_owned(), None), ("Choose when pairing".to_owned(), muted)]);
                } else {
                    parts.push(("Choose a kind".to_owned(), None));
                }
                lines.add(chosen, &parts, None);
                lines.on(Mark::Row(Row::Kind));
            }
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
            Some(Reachability { by, listening, needs_kind, .. }) => {
                let room = lines.inside.saturating_sub(LABEL + 7);
                let value = match by {
                    None => ("No one yet".to_owned(), muted),
                    Some(by) => match reachable_by(*by) {
                        full if columns(app, full) <= room => (full.to_owned(), None),
                        _ => (reachable_by_shortly(*by).to_owned(), None),
                    },
                };
                lines.add(chosen, &[(label, None), value], None);
                lines.on(Mark::Row(Row::Reachable));
                if listening.is_empty() && (!*needs_kind || !members.is_empty()) {
                    let reason = if by.is_none() {
                        "Other machines cannot manage this one yet. Choose how it can be reached and check Tailscale or the listening address."
                    } else {
                        "No listener is active. Check Tailscale or the listening address in the daemon log."
                    };
                    lines.said_in(reason, 4, lines.theme.warning);
                }
                if !listening.is_empty() {
                    let label = format!("    {}", pad(app, "Listening at", LABEL));
                    lines.add(None, &[(label, muted), (addresses_or(listening, ""), None)], None);
                }
            }
            None => lines.add(chosen, &[(label, None), untold()], None),
        }
        if !group.dialed_at.is_empty() && self.reachable.as_ref().is_some_and(|here| here.listening != group.dialed_at)
        {
            let dialed = addresses_or(&group.dialed_at, "");
            let label = format!("    {}", pad(app, "Dialed by the group at", LABEL));
            lines.add(None, &[(label, muted), (dialed, None)], None);
        }
        self.startup_line(lines, LABEL);
        for listed in self.unused() {
            let chosen = Some(self.cursor == Some(Row::Code(listed.id)));
            let name = one_line(app, &listed.name);
            let label = pad(app, &format!("Code {} for {name}", listed.id), LABEL);
            let left = format!("not yet used, expires in {}", lasting(listed.expires - self.now));
            lines.add(chosen, &[(label, None), (left, muted)], None);
            lines.on(Mark::Row(Row::Code(listed.id)));
            let Some(code) = self.code.as_ref().filter(|made| made.id == listed.id) else { continue };
            lines.continuation(&code.code.written());
            match &self.reachable {
                None => lines.said("Not yet told by the daemon where it listens, so no pairing link shows.", 0),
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
        }
    }

    fn device_lines(&self, lines: &mut Lines, group: &MachinesListed) {
        let (app, muted) = (lines.app, Some(lines.theme.muted));
        lines.text(pairing_title(group));
        if let Some(release) = &self.release {
            let running = one_line(app, &release.running);
            lines.said(&format!("This machine · Lithium {running} · {:?} updates", release.channel), 0);
        }
        lines.text("");
        if joining(group) {
            lines.said("Choose the hub or a member that can reach it. If both machines are unpaired, the one you choose becomes the hub.", 0);
        } else {
            lines.said(
                "Choose the new machine. If it isn’t listening yet, select Join a group on that machine instead.",
                0,
            );
        }
        lines.text("Your Tailscale devices");
        match &self.tailnet {
            None => lines.said("Asking Tailscale for this machine's devices.", 4),
            Some(Err(reason)) => lines.said_in(&shown_reason(app, reason), 4, lines.theme.warning),
            Some(Ok(available)) => {
                if !available.is_empty() {
                    lines.said("A device can be online without running Lithium.", 0);
                }
                let devices: Vec<_> = available
                    .iter()
                    .map(|device| {
                        let addresses = device.addresses.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
                        (device, one_line(app, &device.name), addresses)
                    })
                    .collect();
                let width = devices.iter().map(|(_, name, _)| columns(app, name)).max().unwrap_or(0);
                for (device, name, addresses) in &devices {
                    let row = device.addresses.first().copied().map(Row::Device);
                    let online = match device.online {
                        true => ("online".to_owned(), Some(lines.theme.success)),
                        false => ("offline".to_owned(), Some(lines.theme.warning)),
                    };
                    let parts = [(pad(app, name, width), None), (addresses.clone(), muted)];
                    lines.add(row.as_ref().map(|row| self.cursor.as_ref() == Some(row)), &parts, Some(online));
                    if let Some(row) = row {
                        lines.on(Mark::Row(row));
                    }
                }
                if devices.is_empty() {
                    lines
                        .said("No new devices found. Check the Tailscale account on both machines or pair by code.", 4);
                }
            }
        }
        lines.text("");
        lines.add(Some(self.cursor == Some(Row::ByCode)), &[("Pair by code".to_owned(), None)], None);
        lines.on(Mark::Row(Row::ByCode));
        lines.said("On the other machine, press A in Settings > Environments.", 4);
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
            Choosing::Kind(None, _) if self.pairing.is_some() => {
                vec![("How will you use this machine?".to_owned(), None)]
            }
            Choosing::Kind(None, _) => vec![("Kind of this machine".to_owned(), None)],
            Choosing::Kind(Some(name), _) => {
                let set = "set by asking it, while it can be dialed".to_owned();
                vec![(format!("Kind of {}", one_line(lines.app, name)), None), (set, muted)]
            }
        };
        lines.add(None, &heading, None);
        if matches!(on, Choosing::Kind(None, _))
            && self.reachable.as_ref().is_some_and(|here| here.needs_kind && here.by.is_none())
        {
            lines.said("Setup enables listening on Tailscale if installed. Your other devices signed in as you can then pair without a code.", 0);
        }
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
        let disconnected = down(&member.name).filter(|_| reached && !member.off && !self.lost);
        lines.add(
            None,
            &[(name.clone(), None), (kind_title(member.kind).to_owned(), muted)],
            Some(self.availability(lines.theme, member.availability())),
        );
        if self.lost {
            lines.said("Waiting for this machine's daemon.", 0);
        } else if let Some(links) = machines::connections(member) {
            lines.said(&one_line(app, &links), 0);
        } else if member.availability() == Availability::Unknown {
            lines.said("Some members cannot report their connections right now.", 0);
        }
        lines.text("");
        if reached {
            lines.said(&format!("Address   {}", addresses_or(&member.addresses, "")), 0);
        }
        if !self.lost {
            lines.said(&self.direct_link(member), 0);
        }
        if let Some(disconnected) = disconnected {
            let said =
                |action: &str| format!("{action} outgoing connection. {}", shown_reason(app, &disconnected.reason));
            let said = match (apart_said(&name, disconnected.outage), disconnected.outage) {
                (Some(apart), _) => format!("{apart}."),
                (None, Outage::Untried) => "Trying to connect directly.".to_owned(),
                (None, Outage::Retrying) => said("Retrying the"),
                (None, _) => said("Could not open an"),
            };
            lines.said(&said, 0);
        }
        if !reached && !member.connected && !self.lost {
            let why = "This member has no known listening address.";
            lines.said(why, 0);
        }
        if !member.connected
            && let Some(unreached) = self.unreached(&name)
        {
            lines.said(&unreached, 0);
        }
        lines.text("");
        for row in self.member_rows() {
            let Row::Switch(switch) = row else {
                if row == Row::TransferHub {
                    let parts = [(pad(app, "Transfer hub", 24), None), (format!("to {name}"), muted)];
                    lines.add(Some(self.cursor == Some(Row::TransferHub)), &parts, None);
                    lines.on(Mark::Row(Row::TransferHub));
                } else {
                    self.startup_line(lines, 24);
                }
                continue;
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
            let mut parts = vec![(pad(app, title, 24), None)];
            parts.extend(value.map(|value| (value.to_owned(), None)));
            parts.push((means.to_owned(), muted));
            let chosen = self.cursor == Some(Row::Switch(switch));
            lines.add(Some(chosen), &parts, None);
            lines.on(Mark::Row(Row::Switch(switch)));
        }
    }

    fn startup_line(&self, lines: &mut Lines, width: usize) {
        let (state, hint) = match &self.startup {
            Some(Startup::Known { enabled: true, .. }) => ("On", ""),
            Some(Startup::Known { enabled: false, .. }) => ("Off", "Start lithiumd manually after reboot"),
            Some(Startup::Pending(_, true)) => ("Saving…", ""),
            Some(Startup::Failed(_)) => ("Unavailable", ""),
            _ if self.lost => ("Unknown", ""),
            _ => ("Checking…", ""),
        };
        let label = pad(lines.app, "Start at login", width);
        let parts = [(label, None), (state.into(), None), (hint.into(), Some(lines.theme.muted))];
        lines.add(Some(self.cursor == Some(Row::Startup)), &parts, None);
        lines.on(Mark::Row(Row::Startup));
        if let Some(Startup::Failed(reason)) = &self.startup {
            lines.said(&shown_reason(lines.app, reason), 4);
        }
    }

    fn request_startup(&mut self, enabled: Option<bool>, cx: &mut dyn Context) {
        let machine = match &self.opened {
            Some(Destination::Here) => None,
            Some(Destination::Member(name)) => Some(name.clone()),
            _ => return,
        };
        let ticket = cx.daemons().startup(machine, enabled);
        cx.hear(ticket);
        self.startup = Some(Startup::Pending(ticket, enabled.is_some()));
    }

    fn availability(&self, theme: Theme, status: Availability) -> Part {
        let status = if self.lost { Availability::Unknown } else { status };
        let color = match status {
            Availability::Online => theme.success,
            Availability::Offline | Availability::Unknown => theme.muted,
        };
        (machines::availability(status).to_owned(), Some(color))
    }

    fn direct_link(&self, member: &Member) -> String {
        match (member.connected, member.last_connected) {
            (true, Some(since)) => format!("Direct connection for {}", lasting(self.now.saturating_sub(since))),
            (true, None) => "Direct connection active".to_owned(),
            (false, Some(at)) => format!("No direct connection. Last connected here at {}", clock(at)),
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

struct Lines<'a> {
    app: &'a App,
    theme: Theme,
    inside: usize,
    drawn: Vec<View>,
    kept: Option<std::ops::Range<usize>>,
    rows: Vec<(Mark, View)>,
}

type Part = (String, Option<Color>);

impl Lines<'_> {
    fn on(&mut self, mark: Mark) {
        if let Some(line) = self.drawn.last() {
            self.rows.push((mark, line.clone()));
        }
    }

    fn add(&mut self, chosen: Option<bool>, parts: &[Part], right: Option<Part>) {
        let app = self.app;
        let view = View::new(app).row().padding_x(1).overflow(Overflow::Hidden);
        let mut room = self.inside;
        if let Some(chosen) = chosen {
            if chosen {
                self.kept = Some(self.drawn.len()..self.drawn.len() + 1);
                view.bg(self.theme.highlight_bg);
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
            view.add(&shown(part, *color));
        }
        if let Some((right, color)) = right {
            view.add(&shown(format!("{}{right}", " ".repeat(room + kept - columns(app, &right))), color));
        }
        self.drawn.push(view);
    }

    /// Keep the code in view with the row that revokes it, even in a short terminal.
    fn continuation(&mut self, text: &str) {
        if let Some(range) = &mut self.kept
            && range.end == self.drawn.len()
        {
            range.end += 1;
        }
        let indent = self.inside.saturating_sub(columns(self.app, text)).min(4);
        self.text(&format!("{}{text}", " ".repeat(indent)));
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

fn can_transfer(group: &MachinesListed, member: &Member) -> bool {
    group.is_hub && !member.off && member.can_be_dialed()
}

fn initial_row(group: &MachinesListed) -> Row {
    Row::Open(if group.members.is_empty() { Destination::Add } else { Destination::Here })
}

fn joining(group: &MachinesListed) -> bool {
    group.members.is_empty() && !group.is_hub
}

pub fn pairing_title(group: &MachinesListed) -> &'static str {
    if joining(group) { "Join a group" } else { "Add machine" }
}

const LOCAL_SUFFIX: &str = " (this machine)";

fn local_label(app: &App, group: &MachinesListed, room: usize) -> String {
    match &group.local_name {
        Some(name) if room >= LOCAL_SUFFIX.len() + 2 => {
            let name = cut_end(app, &one_line(app, name), room - LOCAL_SUFFIX.len());
            format!("{name}{LOCAL_SUFFIX}")
        }
        _ => machines::THIS_MACHINE.to_owned(),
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
        MachineKind::Controller => "Send work to other machines. No projects or agents run here.",
        MachineKind::Worker => "Receive delegated work from the group. Start new conversations on another machine.",
        MachineKind::Both => "Start conversations here, send work and receive work from the group.",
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

/// Whether enter on the switch takes something away, which is confirmed first.
fn is_on(member: &Member, switch: Switch) -> bool {
    match switch {
        Switch::On => !member.off,
        Switch::Kind => false,
        Switch::Remove => true,
    }
}

fn pad(app: &App, text: &str, width: usize) -> String {
    format!("{text}{}", " ".repeat(width.saturating_sub(columns(app, text))))
}

impl MachinesPage {
    /// What the screen does once the page has asked something.
    fn chose(&mut self, chosen: Option<MachinesPageChoice>, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        match chosen {
            Some(MachinesPageChoice::Back) if self.from_settings => DialogOutcome::Settings(None),
            Some(MachinesPageChoice::Back) => DialogOutcome::Close,
            Some(MachinesPageChoice::Updates) => {
                around.close();
                around.queue(Ask::Run(Command::Settings));
                around.queue(Ask::OpenDialog(DialogOpen::Settings(Section::Updates)));
                DialogOutcome::Took
            }
            Some(MachinesPageChoice::Providers(name)) => {
                if let Some(on) = around.daemons().machines().named(&name)
                    && around.up(on)
                {
                    around.queue(Ask::Providers(on));
                } else {
                    self.said =
                        Some(("Waiting for a connection to this machine. Try again once connected.".into(), true));
                }
                DialogOutcome::Took
            }
            Some(MachinesPageChoice::Startup(on)) => {
                self.request_startup(Some(on), around);
                DialogOutcome::Took
            }
            Some(MachinesPageChoice::Ask(asked)) => {
                self.send(asked, around);
                DialogOutcome::Took
            }
            None => DialogOutcome::Took,
        }
    }
}

impl Feature for MachinesPage {
    fn available(&self, _: &App, _: Command, model: &Model) -> bool {
        model.up(Machine::HERE) && !model.starting()
    }

    fn title(&self, _: &App, _: Command, _: &Model) -> &'static str {
        self.group.as_ref().map_or("Pair a machine", pairing_title)
    }

    fn run(&mut self, _: &App, _: Command, cx: &mut dyn Context) {
        self.open(true, cx);
    }

    fn heard(&mut self, app: &App, ticket: Ticket, _: Machine, answer: Answer, cx: &mut dyn Context) {
        if self.reading_release.take_if(|pending| *pending == ticket).is_some() {
            self.release = match answer {
                Answer::Response(Response::Machines(MachinesResponse::Release(status))) => Some(status),
                _ => None,
            };
        } else if matches!(self.startup, Some(Startup::Pending(pending, _)) if pending == ticket) {
            let result = match answer {
                Answer::Response(response) => answered(response),
                Answer::Dropped => Err("No reply. Refresh to check startup at login.".into()),
            };
            self.startup = Some(match result {
                Ok(MachinesResponse::Startup { enabled, uses_linger, .. }) => Startup::Known { enabled, uses_linger },
                Ok(_) => Startup::Failed(NOT_ASKED.into()),
                Err(reason) => Startup::Failed(reason),
            });
        } else if let Answer::Response(response) = answer {
            self.answered(app, ticket, response, cx);
        }
    }

    /// Each telling of the group or of the reachability is taken, open or not, whether or not it differs, as what was
    /// asked waits for the telling after it.
    fn refresh(&mut self, _: &App, cx: &mut dyn Context) -> bool {
        let told = cx.daemons().group_told();
        let (listed, reached) = (told.0 != self.told.0, told.1 != self.told.1);
        self.told = told;
        if listed && let Some(group) = cx.daemons().machines_listed().cloned() {
            self.listed(group);
            if self.opened == Some(Destination::Add) {
                // Only the daemon can match devices, including members that have no listening address.
                self.send(Asked::Devices, cx);
            }
        }
        if reached && let Some(reachable) = cx.daemons().reachability().cloned() {
            self.reached(reachable);
        }
        if !self.lost && self.startup.is_none() {
            self.request_startup(None, cx);
        }
        listed || reached
    }
}

impl Dialog for MachinesPage {
    fn shown_again(&mut self, _: &App) {
        self.choice.reset();
    }

    fn has_input(&self) -> bool {
        self.asking.as_ref().is_some_and(|(_, text)| !text.is_empty())
    }

    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, among the machines", self.named.all())
    }

    fn hidden(&mut self, _: &App, _: &mut dyn DialogSurroundings) {
        self.opened = None;
        self.startup = None;
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        self.view.visible(true);
        Dialog::draw(self, app, around);
    }

    fn key(&mut self, _: &App, key: &KeyEvent, _: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        let chosen = MachinesPage::key(self, key);
        self.chose(chosen, around)
    }

    /// Not while the page asks for something, which enter would answer.
    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        match self.window.pointed(row).filter(|_| self.asking.is_none())? {
            Mark::Row(row) => self.cursor = Some(row),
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
}

#[cfg(test)]
mod tests {
    use crate::screen::StartPage;
    use crate::testing::{Reconnected, in_settings, settled, starting};
    use lithium_client::link::{Disconnected, Outage};
    use lithium_protocol::GroupUpdate;
    use lithium_protocol::machines::{MachineKind, Member, ReachableBy};

    fn line<'a>(frame: &'a str, text: &str) -> &'a str {
        frame.lines().find(|line| line.contains(text)).unwrap_or_else(|| panic!("no {text:?} in\n{frame}"))
    }

    fn member(name: &str) -> Member {
        let addresses = vec!["192.0.2.7:7300".parse().unwrap()];
        Member {
            name: name.to_owned(),
            addresses,
            kind: MachineKind::Both,
            off: false,
            connected: false,
            other_links: Some(Vec::new()),
            last_connected: None,
        }
    }

    fn listed(members: Vec<Member>) -> GroupUpdate {
        GroupUpdate::Machines(lithium_protocol::MachinesListed { members, ..Default::default() })
    }

    #[test]
    fn enabling_a_provider_on_a_paired_machine_leaves_the_current_machine_alone() {
        use crate::testing::{FromMachine, WholeList, among, mark};
        use lithium_client::machine::Machine;
        use lithium_protocol::{Account, AccountChange, ClientMessage, Limits};

        let (app, machines, sent) = among(100, 24, StartPage::Home { agent: None }, &["studio"], |_| Machine::HERE);
        let studio = machines.named("studio").unwrap();
        let account = Account {
            id: "codex".into(),
            provider: "codex".into(),
            enabled: false,
            missing_programs: vec![],
            name: "Codex".into(),
            arguments: None,
            limits: Limits::NoSource,
        };
        let offer = WholeList { accounts: vec![account], ..Default::default() };
        app.proxy().send(offer.clone()).unwrap();
        app.proxy().send(FromMachine { machine: studio, said: offer }).unwrap();
        app.proxy().send(listed(vec![member("studio")])).unwrap();
        settled(&app);
        in_settings(&app, &["Environments"]);
        mark(&app, "studio");
        app.press("e");
        app.press("space");
        app.press("enter");
        settled(&app);
        let changes: Vec<_> = sent
            .borrow()
            .iter()
            .filter_map(|(machine, message)| match message {
                ClientMessage::ChangeAccount(request) => Some((*machine, request.change.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(changes, [(studio, AccountChange::SetProviderEnabled { provider: "codex".into(), enabled: true })]);
    }

    #[test]
    fn how_this_machine_can_be_reached_shows_only_while_its_daemon_is_there() {
        let (app, _) = starting(100, 24, StartPage::Home { agent: None });
        in_settings(&app, &["Environments"]);
        app.proxy().send(listed(vec![member("hs420")])).unwrap();
        let said = |by| GroupUpdate::Reachability {
            needs_kind: false,
            kind: MachineKind::Both,
            by: Some(by),
            listening: Vec::new(),
        };
        app.proxy().send(said(ReachableBy::Tailscale)).unwrap();
        settled(&app);
        app.press("enter");
        let told = settled(&app);
        app.press("down");
        app.press("enter");
        let choosing = settled(&app);
        app.proxy().send(Disconnected { reason: "the daemon stopped".to_owned(), outage: Outage::Retrying }).unwrap();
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
