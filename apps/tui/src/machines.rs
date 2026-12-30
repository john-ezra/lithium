//! The daemon alone pairs and keeps the group; `lithium pair` only asks it. The pairing link here is shared with the
//! machines page.

use crate::fit::printable_line;
use lithium_client::data::{
    HubAction, MachineKind, Member, PairedPhone, PairingCode, ReachableBy, TailnetDevice, UnusedCode,
};
use lithium_client::link::Link;
use lithium_client::pairing::{
    ADDRESS_FAULT, NOT_ASKED, PairingLink, a_kind, answered, availability, connections, forgot, forgot_phone, kind_set,
    lasting, paired, pairing_link, phone_invitation, read_pairing_link, revoked, switched,
};
use lithium_client::response::Response;
use lithium_client::response::machines::MachinesResponse;
use std::io::IsTerminal;
use std::net::SocketAddr;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub const HELP: &str = "\
Usage: lithium pair <action>

Join a group:
  --allow <name> [--as <kind>] Create a one-use, five-minute invitation
  --requests                   List pending Tailscale requests
  --approve <id> [--as <kind>] Approve a pending request and its role
  <name> <ip:port> <code>      Pair by code
  <name> <link>                Pair by link
  --tailscale                  List your Tailscale devices
  --tailscale <device> [<name>] [--port <port>]

New members default to worker. Grant controller or both only to trusted machines.
Both full roles can access group conversations, files and terminals.
Append --kind <kind> when joining to require that role.

Manage the group:
  --hub                        Show the current hub and what needs attention
  --create-group               Create a group with this machine as hub
  --move-hub <name>            Transfer authority, or resume the move
  --recover-hub --confirm      Replace a lost group from this machine
  --join-replacement <name> <link>
                               Leave the old group and join its replacement

Manage machines:
  --list                       Show machines, connections and unused codes
  --kind                       Show machine roles
  --kind <kind> [--of <name>]  Set the role here or on another machine
  --lan on|off                 Remember whether to listen on the local network
  --reachable-by <mode>        Choose how machines can pair with this one
  --revoke <number>            Revoke an unused code from --list
  --switch-off <name>          Unlink locally and stop work sent from here
  --switch-on <name>           Reconnect locally
  --forget <name>              Remove a machine from the whole group

Manage phones:
  --phone [<name>]             Show a one-use, five-minute link and its QR code
  --phones                     List paired phones
  --forget-phone <name>        Remove a phone and end its connection

Without a name, a phone is listed under its own.
A phone reads and starts threads as you do here. It changes no settings.

Kinds: controller (send), worker (receive), both
Modes: code, tailscale
Use --lan on for links on a trusted network without Tailscale.
Tailscale devices signed in as you can request approval without a code.";

/// What `lithium pair` asks, each as its arguments name it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairCommand {
    Hub(HubAction),
    Allow(String, MachineKind),
    Pair {
        name: String,
        link: PairingLink,
    },
    List,
    Forget(String),
    Switch {
        name: String,
        on: bool,
    },
    Revoke(u64),
    /// Without a name, the phone is kept under its own for itself.
    Phone(Option<String>),
    Phones,
    ForgetPhone(String),
    Tailnet,
    PairTailnet {
        device: String,
        name: Option<String>,
        port: Option<u16>,
    },
    SetReachability(ReachableBy),
    SetLan(bool),
    /// Of every machine in the group.
    Kinds,
    SetKind {
        machine: Option<String>,
        kind: MachineKind,
    },
}

impl PairCommand {
    async fn ask(self, link: &mut Link, kind: Option<MachineKind>) -> Response {
        match self {
            Self::Hub(action) => link.hub(action).await,
            Self::Allow(name, kind) => link.make_pairing_code(name, kind).await,
            Self::Pair { name, link: invitation } => link.pair_machine(name, invitation, kind).await,
            Self::List => link.list_machines().await,
            Self::Forget(name) => link.forget_machine(name).await,
            Self::Switch { name, on } => link.switch_machine(name, on).await,
            Self::Revoke(code) => link.revoke_pairing_code(code).await,
            Self::Phone(name) => link.make_phone_code(name).await,
            Self::Phones => link.list_phones().await,
            Self::ForgetPhone(name) => link.forget_phone(name).await,
            Self::Tailnet => link.list_tailnet().await,
            Self::PairTailnet { device, name, port } => link.pair_tailnet_device(device, name, port, kind).await,
            Self::SetLan(on) => link.set_lan(on).await,
            Self::SetReachability(by) => link.set_reachability(by).await,
            Self::Kinds => link.list_machines().await,
            Self::SetKind { machine, kind } => link.set_kind(machine, kind).await,
        }
    }

    fn done(&self) -> Option<String> {
        match self {
            Self::Pair { name, .. } => Some(paired(&printable_line(name))),
            Self::Forget(name) => Some(forgot(&printable_line(name))),
            Self::Revoke(code) => Some(revoked(*code)),
            Self::ForgetPhone(name) => Some(forgot_phone(&printable_line(name), None)),
            _ => None,
        }
    }
}

const NO_ADDRESS: &str = "No address to share. Start Tailscale or use lithium pair --lan on for a trusted local network, then create a new link.";

/// Follows the member's name. For a member with no known address.
const CANNOT_BE_DIALED: &str = "cannot be dialed";

fn kind_name(kind: MachineKind) -> &'static str {
    match kind {
        MachineKind::Controller => "controller",
        MachineKind::Worker => "worker",
        MachineKind::Both => "both",
    }
}

use lithium_client::amounts::clock;

pub fn command(args: &[&str]) -> Result<(PairCommand, Option<MachineKind>), String> {
    let (args, kind) = match args {
        [_, .., "--kind"] => return Err("--kind requires controller, worker or both when pairing".to_owned()),
        [args @ .., "--kind", kind] if !args.is_empty() => (args, Some(kind.parse()?)),
        _ => (args, None),
    };
    let command = parse(args)?;
    if kind.is_some() && !matches!(command, PairCommand::Pair { .. } | PairCommand::PairTailnet { .. }) {
        return Err("Append --kind only when joining. Use --as to choose the invited machine's role.".to_owned());
    }
    Ok((command, kind))
}

fn parse(args: &[&str]) -> Result<PairCommand, String> {
    match *args {
        ["--hub"] => Ok(PairCommand::Hub(HubAction::Status)),
        ["--create-group"] => Ok(PairCommand::Hub(HubAction::Create)),
        ["--move-hub", name] => Ok(PairCommand::Hub(HubAction::Move { name: name.into() })),
        ["--recover-hub", "--confirm"] => Ok(PairCommand::Hub(HubAction::Recover)),
        ["--join-replacement", name, link] => Ok(PairCommand::Hub(HubAction::join_replacement(name, link)?)),
        ["--allow", allowed] => Ok(PairCommand::Allow(allowed.to_owned(), MachineKind::Worker)),
        ["--allow", allowed, "--as", kind] => Ok(PairCommand::Allow(allowed.to_owned(), kind.parse()?)),
        ["--list"] => Ok(PairCommand::List),
        ["--forget", removed] => Ok(PairCommand::Forget(removed.to_owned())),
        ["--lan", "on"] => Ok(PairCommand::SetLan(true)),
        ["--lan", "off"] => Ok(PairCommand::SetLan(false)),
        ["--lan", ..] => Err("lithium pair --lan takes on or off".to_owned()),
        ["--reachable-by", by] => Ok(PairCommand::SetReachability(reachable_by(by)?)),
        ["--kind"] => Ok(PairCommand::Kinds),
        ["--kind", kind] => Ok(PairCommand::SetKind { machine: None, kind: kind.parse()? }),
        ["--kind", kind, "--of", name] => {
            Ok(PairCommand::SetKind { machine: Some(name.to_owned()), kind: kind.parse()? })
        }
        ["--switch-off", switched] => Ok(PairCommand::Switch { name: switched.to_owned(), on: false }),
        ["--switch-on", switched] => Ok(PairCommand::Switch { name: switched.to_owned(), on: true }),
        [gone @ ("--agents" | "--agents-on" | "--agents-off" | "--from" | "--here"), ..] => {
            Err(format!("{gone} was removed. Use 'lithium pair --kind' to manage machine roles."))
        }
        ["--revoke", number] => {
            let code = number.parse().map_err(|_| "lithium pair --revoke takes a code's number, as --list shows it")?;
            Ok(PairCommand::Revoke(code))
        }
        ["--phone"] => Ok(PairCommand::Phone(None)),
        ["--phone", name] => Ok(PairCommand::Phone(Some(name.to_owned()))),
        ["--phones"] => Ok(PairCommand::Phones),
        ["--forget-phone", name] => Ok(PairCommand::ForgetPhone(name.to_owned())),
        ["--tailscale"] => Ok(PairCommand::Tailnet),
        ["--tailscale", ref rest @ ..] => tailnet_pairing(rest),
        [reached, address, code] if !reached.starts_with('-') => {
            // The argument is not shown: a code given where the address goes would be printed.
            let address: SocketAddr = address.parse().map_err(|_| ADDRESS_FAULT.to_owned())?;
            let code = PairingCode::read(code)?;
            Ok(PairCommand::Pair { name: reached.to_owned(), link: PairingLink { address, alternates: vec![], code } })
        }
        [reached, link] if !reached.starts_with('-') => {
            Ok(PairCommand::Pair { name: reached.to_owned(), link: read_pairing_link(link)? })
        }
        [] => Err("choose a pairing action".to_owned()),
        [action @ ("--allow" | "--forget" | "--switch-off" | "--switch-on" | "--forget-phone")] => {
            Err(format!("{action} requires a name. Try 'lithium pair {action} <name>'."))
        }
        ["--revoke"] => Err("--revoke requires a code number from 'lithium pair --list'".to_owned()),
        ["--reachable-by"] => Err("--reachable-by requires code or tailscale".to_owned()),
        ["--kind", _, "--of"] => Err("--of requires a machine name".to_owned()),
        [flag] if flag.starts_with('-') => Err("unknown pairing option".to_owned()),
        [_] => Err("give a pairing link or an address and code after the name".to_owned()),
        _ => Err("unexpected pairing arguments".to_owned()),
    }
}

fn reachable_by(word: &str) -> Result<ReachableBy, String> {
    match word {
        "code" => Ok(ReachableBy::Code),
        "tailscale" => Ok(ReachableBy::Tailscale),
        _ => Err("lithium pair --reachable-by takes code or tailscale".to_owned()),
    }
}

/// `by` is `None` where it was never set and the daemon was started with no place to listen.
fn reachability(kind: MachineKind, by: Option<ReachableBy>, listening: &[SocketAddr]) -> String {
    let role = a_kind(kind);
    let addresses: Vec<_> = listening.iter().map(SocketAddr::to_string).collect();
    let listens = match addresses.is_empty() {
        true => "No listener is active. Check the daemon log and Tailscale or LITHIUM_LISTEN.".to_owned(),
        false => format!("Its daemon listens for other machines at {}.", addresses.join(", ")),
    };
    let pairing = by.map(|by| match by {
        ReachableBy::Code => "pairing requires a code",
        ReachableBy::Tailscale => "your Tailscale devices can request pairing for you to approve",
    });
    match pairing {
        None => format!(
            "This machine is {role}. To accept connections, use lithium pair --reachable-by tailscale or lithium pair --lan on."
        ),
        Some(pairing) => format!("This machine is {role} and {pairing}. {listens}"),
    }
}

fn tailnet_pairing(args: &[&str]) -> Result<PairCommand, String> {
    let (mut named, mut port) = (Vec::new(), None);
    let mut args = args.iter();
    while let Some(&arg) = args.next() {
        match arg {
            "--port" => {
                let given = args.next().ok_or("--port needs a port")?;
                port = Some(given.parse().ok().filter(|port| *port != 0).ok_or("a port is a number from 1 to 65535")?);
            }
            flag if flag.starts_with('-') => {
                return Err("unknown option for --tailscale. Use --port or --kind".to_owned());
            }
            _ => named.push(arg),
        }
    }
    let (device, name) = match named[..] {
        [device] => (device, None),
        [device, name] => (device, Some(name.to_owned())),
        _ => return Err("lithium pair --tailscale takes a device, and the name to know it by, if any".to_owned()),
    };
    Ok(PairCommand::PairTailnet { device: device.to_owned(), name, port })
}

pub async fn run((command, kind): (PairCommand, Option<MachineKind>), path: &Path) -> Result<String, String> {
    let mut link = Link::connect_for_machines(path).await.map_err(|error| error.to_string())?;
    let mut answer = answered(command.clone().ask(&mut link, kind).await)?;
    if let MachinesResponse::PairingPending { id } = answer {
        eprintln!(
            "Waiting for approval of request {id}. In Settings > Group > Members & roles on the other machine or any Controller or Both in its group, approve within five minutes. Press Ctrl+C to cancel."
        );
        answer = answered(link.finish_pairing().await)?;
    }
    match (command, answer) {
        (PairCommand::Hub(_), MachinesResponse::Hub(summary)) => Ok(summary),
        (PairCommand::Allow(name, kind), MachinesResponse::Code { id, code, seconds, listening }) => {
            let (minutes, name) = (seconds / 60, printable_line(&name));
            let mut said = format!(
                "Code {id} for {name} as {kind:?}, good once and for {minutes} minutes\n\n    {}\n\n",
                code.written()
            );
            if listening.is_empty() {
                said += NO_ADDRESS;
            } else {
                let addresses: Vec<_> = listening.iter().map(SocketAddr::to_string).collect();
                said += &format!(
                    "On {name}, run lithium pair with the name it is to know this machine by and this pairing link, \
                     which holds this machine's addresses, tried in turn, and the code:\n\n    {}\n\nor with an \
                     address of this machine's and the code.\nThis daemon listens for other machines at {}.",
                    pairing_link(&listening, &code),
                    addresses.join(", "),
                );
            }
            said += &format!("\nlithium pair --revoke {id} takes the code back before it is used.");
            Ok(said)
        }
        (PairCommand::Phone(name), MachinesResponse::Code { id, code, seconds, listening }) => {
            let phone = name.map_or_else(|| "a phone".to_owned(), |name| printable_line(&name));
            let made = format!("Code {id} for {phone}, good once and for {} minutes", seconds / 60);
            let invited = if listening.is_empty() {
                NO_ADDRESS.to_owned()
            } else {
                phone_invitation(&code.phone_link(&listening), std::io::stdout().is_terminal())
            };
            Ok(format!("{made}\n\n{invited}\nlithium pair --revoke {id} takes the code back before it is used."))
        }
        (PairCommand::Phones, MachinesResponse::Phones(phones)) => Ok(phones_listed(&phones.paired)),
        (command, MachinesResponse::Done) if let Some(said) = command.done() => {
            Ok(if matches!(command, PairCommand::Forget(_)) { with_notices(said, &mut link).await } else { said })
        }
        (PairCommand::Switch { name, on }, MachinesResponse::Switched { told, not_told }) => {
            Ok(switched(&printable_line(&name), on, told, not_told))
        }
        (PairCommand::PairTailnet { .. }, MachinesResponse::Paired { name, .. }) => Ok(paired(&printable_line(&name))),
        (PairCommand::SetLan(on), MachinesResponse::Reachability { lan: Some(lan), listening, .. }) if lan == on => {
            Ok(match (lan, listening.is_empty()) {
                (false, _) => "Local network listening is off.".to_owned(),
                (true, true) => {
                    "Local network listening is enabled, but no address is available. Check the network and daemon log."
                        .to_owned()
                }
                (true, false) => {
                    "Local network listening is on. Create a link with lithium pair --allow <name>.".to_owned()
                }
            })
        }
        (PairCommand::SetReachability(_), MachinesResponse::Reachability { kind, by, listening, .. }) => {
            Ok(reachability(kind, by, &listening))
        }
        (PairCommand::SetKind { machine, kind: asked }, MachinesResponse::Kind { machine: of, kind })
            if machine == of =>
        {
            let mut set = kind_set(machine.as_deref().map(printable_line).as_deref(), asked, kind)?;
            if machine.is_none()
                && let Ok(MachinesResponse::Reachability { kind, by, listening, .. }) =
                    answered(link.read_reachability().await)
            {
                set.push('\n');
                set.push_str(&reachability(kind, by, &listening));
            }
            Ok(with_notices(set, &mut link).await)
        }
        (PairCommand::Tailnet, MachinesResponse::Tailnet(devices)) => Ok(tailnet_listed(&devices)),
        (
            what @ (PairCommand::List | PairCommand::Kinds),
            MachinesResponse::Machines { members, dialed_at, codes, trust },
        ) => {
            let MachinesResponse::Reachability { needs_kind, kind, by, listening, .. } =
                answered(link.read_reachability().await)?
            else {
                return Err(NOT_ASKED.to_owned());
            };
            let mut lines = trust.notices();
            if needs_kind && members.is_empty() {
                lines.push("This machine is local only. Use lithium pair --help to connect another machine.".into());
            } else if what == PairCommand::Kinds {
                lines.push(kinds_listed(kind, needs_kind, &members));
            } else {
                let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_secs());
                lines.push(listed(&members, &dialed_at));
                lines.extend(unused(&codes, now));
                lines.push(reachability(kind, by, &listening));
            }
            Ok(lines.join("\n"))
        }
        _ => Err(NOT_ASKED.to_owned()),
    }
}

async fn with_notices(mut set: String, link: &mut Link) -> String {
    if let Ok(MachinesResponse::Machines { trust, .. }) = answered(link.list_machines().await) {
        for notice in trust.notices() {
            set.push('\n');
            set.push_str(&notice);
        }
    }
    set
}

fn phones_listed(phones: &[PairedPhone]) -> String {
    if phones.is_empty() {
        return "No phone is paired with this machine. Pair one with lithium pair --phone.".to_owned();
    }
    let names: Vec<String> = phones.iter().map(|phone| printable_line(&phone.name)).collect();
    let width = names.iter().map(|name| name.chars().count()).max().unwrap_or(0);
    let mut listed = "Phones paired with this machine:".to_owned();
    for (name, phone) in names.iter().zip(phones) {
        listed += &format!("\n    {name:width$}  {}  paired {}", printable_line(&phone.device), clock(phone.paired));
    }
    listed
}

fn kinds_listed(here: MachineKind, needs_kind: bool, members: &[Member]) -> String {
    let mut listed = if needs_kind {
        format!("Choose a kind for this machine. It currently acts as {}.", a_kind(here))
    } else {
        format!("This machine is {}.", a_kind(here))
    };
    if !members.is_empty() {
        listed += "\nThe other machines of its group, each as the hub last gave it:";
        let names: Vec<String> = members.iter().map(|member| printable_line(&member.name)).collect();
        let width = names.iter().map(|name| name.chars().count()).max().unwrap_or(0);
        for (name, member) in names.iter().zip(members) {
            listed += &format!("\n    {name:width$}  {}", kind_name(member.kind));
        }
    }
    listed
}

fn listed(members: &[Member], dialed_at: &[SocketAddr]) -> String {
    let rows: Vec<[String; 4]> = members
        .iter()
        .map(|member| {
            let addresses: Vec<String> = member.addresses.iter().map(ToString::to_string).collect();
            let addresses = if member.can_be_dialed() { addresses.join(", ") } else { CANNOT_BE_DIALED.to_owned() };
            let mut status = availability(member.availability()).to_owned();
            if let Some(links) = connections(member, printable_line) {
                status += &format!("  {links}");
            }
            if member.off {
                status += "  Switched off here";
            }
            if !member.connected
                && let Some(at) = member.last_connected
            {
                status += &format!("  Last direct connection {}", clock(at));
            }
            [printable_line(&member.name), kind_name(member.kind).to_owned(), addresses, status]
        })
        .collect();
    let width = |column: usize| rows.iter().map(|row| row[column].chars().count()).max().unwrap_or(0);
    let (names, kinds, addresses) = (width(0), width(1), width(2));
    let mut listed = "This machine's group holds:".to_owned();
    for row in &rows {
        let line = format!("    {:names$}  {:kinds$}  {:addresses$}  {}", row[0], row[1], row[2], row[3]);
        listed += &format!("\n{}", line.trim_end());
    }
    if rows.is_empty() {
        listed += "\n    no other machine";
    } else {
        let dialed: Vec<String> = dialed_at.iter().map(ToString::to_string).collect();
        listed += &match dialed.is_empty() {
            true => "\nThe group has no address for incoming connections to this machine.".to_owned(),
            false => format!("\nThe group dials this machine at {}.", dialed.join(", ")),
        };
    }
    listed
}

/// `now` is seconds since the Unix epoch.
fn unused(codes: &[UnusedCode], now: u64) -> Option<String> {
    let good: Vec<String> = codes
        .iter()
        .filter(|code| code.expires > now)
        .map(|code| {
            let left = lasting(code.expires - now);
            format!("    {}  for {} as {:?}, expires in {left}", code.id, printable_line(&code.name), code.kind)
        })
        .collect();
    (!good.is_empty()).then(|| {
        format!(
            "Codes not yet used, each good once, which lithium pair --revoke <number> takes back:\n{}",
            good.join("\n")
        )
    })
}

fn tailnet_listed(devices: &[TailnetDevice]) -> String {
    let rows: Vec<[String; 3]> = devices
        .iter()
        .map(|device| {
            let addresses: Vec<_> = device.addresses.iter().map(ToString::to_string).collect();
            let online = if device.online { "online" } else { "offline" };
            [printable_line(&device.name), addresses.join(", "), online.to_owned()]
        })
        .collect();
    let width = |column: usize| rows.iter().map(|row| row[column].chars().count()).max().unwrap_or(0);
    let (names, addresses) = (width(0), width(1));
    let mut listed =
        "The devices on the tailnet signed in to Tailscale as this machine's user, as Tailscale here lists them:"
            .to_owned();
    for (row, device) in rows.iter().zip(devices) {
        let member = device.member.as_ref().map(|name| format!("in the group, as {}", printable_line(name)));
        let line =
            format!("    {:names$}  {:addresses$}  {:7}  {}", row[0], row[1], row[2], member.unwrap_or_default());
        listed += &format!("\n{}", line.trim_end());
    }
    if devices.is_empty() {
        listed += "\n    no device";
    } else if devices.iter().any(|device| device.member.is_none()) {
        listed += "\nUse lithium pair --tailscale <device> to pair with a machine accepting connections.";
    }
    listed
}
