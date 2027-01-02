//! The daemon alone pairs and keeps the group; `lithium pair` only asks it. The pairing link here is shared with the
//! machines page.

use crate::fit::printable_line;
use lithium_client::data::{
    HubAction, MachineAccess, Member, PairedPhone, PairingCode, ReachableBy, TailnetDevice, UnusedCode, WorkSwitches,
};
use lithium_client::link::Link;
use lithium_client::pairing::{
    ACCESS_WORDS, ADDRESS_FAULT, AccessAsked, NOT_ASKED, PairingLink, access_set, answered, availability, connections,
    does, forgot, forgot_phone, lasting, paired, pairing_link, phone_invitation, read_pairing_link, removed_word,
    revoked, switched,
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
  --allow <name> [--as <access>]   Create a one-use, five-minute invitation
  --requests                       List pending Tailscale requests
  --approve <id> [--as <access>]   Approve a pending request and its access
  <name> <ip:port> <code>          Pair by code
  <name> <link>                    Pair by link
  --tailscale                      List your Tailscale devices
  --tailscale <device> [<name>] [--port <port>]

New members default to limited access. Only grant full access to machines you
trust with the group's conversations, files and terminals.
Append --access <access> when joining to require that access.

Manage the group:
  --hub                            Show the current hub and what needs attention
  --create-group                   Create a group with this machine as hub
  --move-hub <name>                Transfer authority, or resume the move
  --recover-hub --confirm          Replace a lost group from this machine
  --join-replacement <name> <link>
                                   Leave the old group and join its replacement

Manage machines:
  --list                           Show machines, connections and unused codes
  --access                         Show each machine's access
  --access <access> [--of <name>]  Set the access here or of another machine
  --lan on|off                     Remember whether to listen on the local network
  --reachable-by <mode>            Choose how machines can pair with this one
  --revoke <number>                Revoke an unused code from --list
  --switch-off <name>              Unlink locally and stop work sent from here
  --switch-on <name>               Reconnect locally
  --forget <name>                  Remove a machine from the whole group

Manage phones:
  --phone [<name>]                 Show a one-use, five-minute link and its QR code
  --phones                         List paired phones
  --forget-phone <name>            Remove a phone and end its connection

Without a name, a phone is listed under its own.
A phone reads and starts threads as you do here. It changes no settings.

<access> is limited or full. Full access has two work switches, each on or off:
  --run-threads on|off             Whether the machine runs your threads
  --take-work on|off               Whether agents on other machines may work on it
A switch you leave out keeps what the machine has, and starts on for a machine
that has none yet.
Modes: code, tailscale
Use --lan on for links on a trusted network without Tailscale.
Tailscale devices signed in as you can request approval without a code.";

/// What `lithium pair` asks, each as its arguments name it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairCommand {
    Hub(HubAction),
    Allow(String, MachineAccess),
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
    /// Sets the access the command line names with it, on this machine where `of` is `None`. Where it names none,
    /// shows that of every machine in the group.
    Access {
        of: Option<String>,
    },
}

impl PairCommand {
    async fn ask(self, link: &mut Link, access: Option<MachineAccess>) -> Response {
        match self {
            Self::Hub(action) => link.hub(action).await,
            Self::Allow(name, access) => link.make_pairing_code(name, access).await,
            Self::Pair { name, link: invitation } => link.pair_machine(name, invitation, access).await,
            Self::List => link.list_machines().await,
            Self::Forget(name) => link.forget_machine(name).await,
            Self::Switch { name, on } => link.switch_machine(name, on).await,
            Self::Revoke(code) => link.revoke_pairing_code(code).await,
            Self::Phone(name) => link.make_phone_code(name).await,
            Self::Phones => link.list_phones().await,
            Self::ForgetPhone(name) => link.forget_phone(name).await,
            Self::Tailnet => link.list_tailnet().await,
            Self::PairTailnet { device, name, port } => link.pair_tailnet_device(device, name, port, access).await,
            Self::SetLan(on) => link.set_lan(on).await,
            Self::SetReachability(by) => link.set_reachability(by).await,
            Self::Access { of } => match access {
                Some(access) => link.set_access(of, access).await,
                None => link.list_machines().await,
            },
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

use lithium_client::amounts::clock;

/// The command, and the access its line names for a machine that has one already or asks for one: the machine joining,
/// or the one `--access` sets. A work switch the line leaves out is settled once the daemon says what that machine has.
pub fn command(args: &[&str]) -> Result<(PairCommand, Option<AccessAsked>), String> {
    let (args, switches) = AccessAsked::switches(args);
    let read = |access: &str| AccessAsked::read(access, &switches);
    match *args.as_slice() {
        ["--kind", ..] | [.., "--kind"] | [.., "--kind", _] => Err(removed_word("--kind").to_owned()),
        ["--allow", allowed, "--as", access] => {
            Ok((PairCommand::Allow(allowed.to_owned(), read(access)?.settle(WorkSwitches::BOTH)), None))
        }
        ["--access", access] => Ok((PairCommand::Access { of: None }, Some(read(access)?))),
        ["--access", access, "--of", name] => {
            Ok((PairCommand::Access { of: Some(name.to_owned()) }, Some(read(access)?)))
        }
        ["--access", _, "--of"] => Err("--of requires a machine name".to_owned()),
        [_, .., "--access"] => Err("--access requires limited or full when pairing".to_owned()),
        [ref joining @ .., "--access", access] if !joining.is_empty() => match parse(joining)? {
            command @ (PairCommand::Pair { .. } | PairCommand::PairTailnet { .. }) => {
                Ok((command, Some(read(access)?)))
            }
            _ => Err("Append --access only when joining. Use --as to choose the invited machine's access.".to_owned()),
        },
        _ if !switches.is_empty() => Err(ACCESS_WORDS.to_owned()),
        ref args => Ok((parse(args)?, None)),
    }
}

fn parse(args: &[&str]) -> Result<PairCommand, String> {
    match *args {
        ["--hub"] => Ok(PairCommand::Hub(HubAction::Status)),
        ["--create-group"] => Ok(PairCommand::Hub(HubAction::Create)),
        ["--move-hub", name] => Ok(PairCommand::Hub(HubAction::Move { name: name.into() })),
        ["--recover-hub", "--confirm"] => Ok(PairCommand::Hub(HubAction::Recover)),
        ["--join-replacement", name, link] => Ok(PairCommand::Hub(HubAction::join_replacement(name, link)?)),
        ["--allow", allowed] => Ok(PairCommand::Allow(allowed.to_owned(), MachineAccess::Limited)),
        ["--list"] => Ok(PairCommand::List),
        ["--forget", removed] => Ok(PairCommand::Forget(removed.to_owned())),
        ["--lan", "on"] => Ok(PairCommand::SetLan(true)),
        ["--lan", "off"] => Ok(PairCommand::SetLan(false)),
        ["--lan", ..] => Err("lithium pair --lan takes on or off".to_owned()),
        ["--reachable-by", by] => Ok(PairCommand::SetReachability(reachable_by(by)?)),
        ["--access"] => Ok(PairCommand::Access { of: None }),
        ["--switch-off", switched] => Ok(PairCommand::Switch { name: switched.to_owned(), on: false }),
        ["--switch-on", switched] => Ok(PairCommand::Switch { name: switched.to_owned(), on: true }),
        [gone @ ("--agents" | "--agents-on" | "--agents-off" | "--from" | "--here"), ..] => {
            Err(format!("{gone} was removed. Use 'lithium pair --access' to set a machine's access."))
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

fn standing(access: MachineAccess) -> String {
    format!("This machine has {}. It {}.", access.name(), does(access))
}

/// How another machine pairs with this one and where it is reached. `by` is `None` where it was never set and the
/// daemon was started with no place to listen.
fn reachability(by: Option<ReachableBy>, listening: &[SocketAddr]) -> String {
    let addresses: Vec<_> = listening.iter().map(SocketAddr::to_string).collect();
    let listens = match addresses.is_empty() {
        true => "No listener is active. Check the daemon log and Tailscale or LITHIUM_LISTEN.".to_owned(),
        false => format!("Its daemon listens for other machines at {}.", addresses.join(", ")),
    };
    match by {
        None => "To accept connections, use lithium pair --reachable-by tailscale or lithium pair --lan on.".to_owned(),
        Some(ReachableBy::Code) => format!("Pairing with it requires a code. {listens}"),
        Some(ReachableBy::Tailscale) => {
            format!("Your Tailscale devices can request pairing for you to approve. {listens}")
        }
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
                return Err("unknown option for --tailscale. Use --port or --access".to_owned());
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

pub async fn run((command, asked): (PairCommand, Option<AccessAsked>), path: &Path) -> Result<String, String> {
    let mut link = Link::connect_for_machines(path).await.map_err(|error| error.to_string())?;
    let access = match (&command, asked) {
        (PairCommand::Access { of }, Some(asked)) => Some(settled(&mut link, of.as_deref(), asked).await?),
        (_, Some(asked)) => Some(settled(&mut link, None, asked).await?),
        (_, None) => None,
    };
    let mut answer = answered(command.clone().ask(&mut link, access).await)?;
    if let MachinesResponse::PairingPending { id } = answer {
        eprintln!(
            "Waiting for approval of request {id}. In Settings > Group > Members & access on the other machine or any machine with full access to its group, approve within five minutes. Press Ctrl+C to cancel."
        );
        answer = answered(link.finish_pairing().await)?;
    }
    match (command, answer) {
        (PairCommand::Hub(_), MachinesResponse::Hub(summary)) => Ok(summary),
        (PairCommand::Allow(name, access), MachinesResponse::Code { id, code, seconds, listening }) => {
            let (minutes, name, grants) = (seconds / 60, printable_line(&name), access.described().to_lowercase());
            let mut said = format!(
                "Code {id} for {name} with {grants}, good once and for {minutes} minutes\n\n    {}\n\n",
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
        (PairCommand::SetReachability(_), MachinesResponse::Reachability { access, by, listening, .. }) => {
            Ok(format!("{} {}", standing(access), reachability(by, &listening)))
        }
        (PairCommand::Access { of }, MachinesResponse::Access { machine, access: held })
            if of == machine
                && let Some(asked) = access =>
        {
            let mut set = access_set(of.as_deref().map(printable_line).as_deref(), asked, held)?;
            if of.is_none()
                && let Ok(MachinesResponse::Reachability { by, listening, .. }) =
                    answered(link.read_reachability().await)
            {
                set.push('\n');
                set.push_str(&reachability(by, &listening));
            }
            Ok(with_notices(set, &mut link).await)
        }
        (PairCommand::Tailnet, MachinesResponse::Tailnet(devices)) => Ok(tailnet_listed(&devices)),
        (
            what @ (PairCommand::List | PairCommand::Access { of: None }),
            MachinesResponse::Machines { members, dialed_at, codes, trust },
        ) => {
            let MachinesResponse::Reachability { needs_access, access, by, listening, .. } =
                answered(link.read_reachability().await)?
            else {
                return Err(NOT_ASKED.to_owned());
            };
            let mut lines = trust.notices();
            if needs_access && members.is_empty() {
                lines.push("This machine is local only. Use lithium pair --help to connect another machine.".into());
            } else if what != PairCommand::List {
                lines.push(access_listed(access, needs_access, &members));
            } else {
                let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_secs());
                lines.push(listed(&members, &dialed_at));
                lines.extend(unused(&codes, now));
                lines.push(format!("{} {}", standing(access), reachability(by, &listening)));
            }
            Ok(lines.join("\n"))
        }
        _ => Err(NOT_ASKED.to_owned()),
    }
}

/// What `asked` comes to, with each work switch it leaves out as `machine` has it, or this machine where `None`. A
/// machine the group does not hold is the daemon's to refuse.
async fn settled(link: &mut Link, machine: Option<&str>, asked: AccessAsked) -> Result<MachineAccess, String> {
    if !asked.leaves_a_switch() {
        return Ok(asked.settle(WorkSwitches::BOTH));
    }
    let has = match machine {
        None => link.read_reachability().await,
        Some(_) => link.list_machines().await,
    };
    let kept = match (machine, answered(has)?) {
        (None, MachinesResponse::Reachability { access, .. }) => access.work(),
        (Some(name), MachinesResponse::Machines { members, .. }) => {
            members.iter().find(|member| member.name == name).map_or(WorkSwitches::BOTH, |member| member.access.work())
        }
        _ => return Err(NOT_ASKED.to_owned()),
    };
    Ok(asked.settle(kept))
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

fn access_listed(here: MachineAccess, needs_access: bool, members: &[Member]) -> String {
    let mut listed = standing(here);
    if needs_access {
        listed += " Nobody chose that yet: set it with lithium pair --access.";
    }
    if !members.is_empty() {
        listed += "\nThe other machines of its group, each as the hub last gave it:";
        let names: Vec<String> = members.iter().map(|member| printable_line(&member.name)).collect();
        let width = names.iter().map(|name| name.chars().count()).max().unwrap_or(0);
        for (name, member) in names.iter().zip(members) {
            listed += &format!("\n    {name:width$}  {}", member.access.described());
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
            [printable_line(&member.name), member.access.described(), addresses, status]
        })
        .collect();
    let width = |column: usize| rows.iter().map(|row| row[column].chars().count()).max().unwrap_or(0);
    let (names, access, addresses) = (width(0), width(1), width(2));
    let mut listed = "This machine's group holds:".to_owned();
    for row in &rows {
        let line = format!("    {:names$}  {:access$}  {:addresses$}  {}", row[0], row[1], row[2], row[3]);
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
            let grants = code.access.described().to_lowercase();
            format!("    {}  for {} with {grants}, expires in {left}", code.id, printable_line(&code.name))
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
