//! The daemon alone pairs and keeps the group; `lithium pair` only asks it. The pairing link here is shared with the
//! machines page.

use crate::fit::printable_line;
use lithium_client::data::{
    Availability, HubAction, MachineKind, Member, PairingCode, ReachableBy, TailnetDevice, UnusedCode,
};
use lithium_client::link::Link;
use lithium_client::response::Response;
use lithium_client::response::machines::MachinesResponse;
use std::net::SocketAddr;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub const HELP: &str = "\
Usage: lithium pair <action>

Join a group:
  --allow <name>               Create a one-use code valid for five minutes
  <name> <ip:port> <code>      Pair by code
  <name> <link>                Pair by link
  --tailscale                  List your Tailscale devices
  --tailscale <device> [<name>] [--port <port>]

Append --kind <kind> when pairing to set this machine's role first.

Manage the group:
  --hub                        Show the current hub
  --create-group               Create a group with this machine as hub
  --move-hub <name>            Transfer authority, or resume the move
  --recover-hub --confirm      Replace a lost group from this machine
  --join-replacement <name> <link>
                               Leave the old group and join its replacement

Manage machines:
  --list                       Show machines, connections and unused codes
  --kind                       Show machine roles
  --kind <kind> [--of <name>]  Set the role here or on another machine
  --reachable-by <mode>        Choose how machines can pair with this one
  --revoke <number>            Revoke an unused code from --list
  --switch-off <name>          Unlink locally and stop work sent from here
  --switch-on <name>           Reconnect locally
  --forget <name>              Remove a machine from the whole group

Kinds: controller (send), worker (receive), both
Modes: code, tailscale
By default, all kinds let your Tailscale devices pair without a code.";

const LINK_SCHEME: &str = "lithium://";

pub const ADDRESS_FAULT: &str = "the address is not an IP address and a port, as 192.0.2.7:7300 or [2001:db8::7]:7300";

/// `lithium://`, the addresses between commas, `#`, and the code as shown, as
/// `lithium://100.64.0.7:7300,192.168.1.7:7300#ABCDE-FGHJK-...`. It carries no name.
pub fn pairing_link(addresses: &[SocketAddr], code: &PairingCode) -> String {
    let addresses: Vec<_> = addresses.iter().map(SocketAddr::to_string).collect();
    format!("{LINK_SCHEME}{}#{}", addresses.join(","), code.written())
}

pub fn is_pairing_link(typed: &str) -> bool {
    typed.trim().starts_with(LINK_SCHEME)
}

/// The error never holds what was typed, which holds the code.
pub fn read_pairing_link(typed: &str) -> Result<(Vec<SocketAddr>, PairingCode), String> {
    let carried = typed.trim().strip_prefix(LINK_SCHEME).and_then(|carried| carried.split_once('#'));
    let Some((addresses, code)) = carried else {
        return Err("a pairing link is lithium://, addresses between commas, #, and a code".to_owned());
    };
    let addresses = addresses.trim_end_matches('/').split(',').map(str::parse).collect::<Result<_, _>>();
    Ok((addresses.map_err(|_| ADDRESS_FAULT.to_owned())?, PairingCode::read(code)?))
}

pub fn paired(name: &str, addresses: &[SocketAddr]) -> String {
    let addresses: Vec<_> = addresses.iter().map(SocketAddr::to_string).collect();
    format!("Paired: {} is in this machine's group, dialed at {}.", printable_line(name), addresses.join(", "))
}

pub fn forgot(name: &str) -> String {
    format!(
        "Removed {} from the group, for every machine in it: it keeps a group of itself alone.",
        printable_line(name)
    )
}

pub fn revoked(code: u64) -> String {
    format!("Revoked code {code}: no machine can pair with it.")
}

pub const NOT_ASKED: &str = "the daemon answered with what was not asked";

/// A refusal, and no answer, fail alike, each with why.
pub fn answered(response: Response) -> Result<MachinesResponse, String> {
    match response {
        Response::Refused(reason) | Response::Machines(MachinesResponse::Unanswered(reason)) => Err(reason),
        Response::Machines(answer) => Ok(answer),
        _ => Err(NOT_ASKED.to_owned()),
    }
}

/// What `lithium pair` asks, each as its arguments name it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairCommand {
    Hub(HubAction),
    Allow(String),
    Pair {
        name: String,
        addresses: Vec<SocketAddr>,
        code: PairingCode,
    },
    List,
    Forget(String),
    Switch {
        name: String,
        on: bool,
    },
    Revoke(u64),
    Tailnet,
    PairTailnet {
        device: String,
        name: Option<String>,
        port: Option<u16>,
    },
    SetReachability(ReachableBy),
    /// Of every machine in the group.
    Kinds,
    SetKind {
        machine: Option<String>,
        kind: MachineKind,
    },
}

impl PairCommand {
    fn pairs(&self) -> bool {
        matches!(self, Self::Pair { .. } | Self::PairTailnet { .. } | Self::Allow(_))
    }

    async fn ask(self, link: &mut Link) -> Response {
        match self {
            Self::Hub(action) => link.hub(action).await,
            Self::Allow(name) => link.make_pairing_code(name).await,
            Self::Pair { name, addresses, code } => link.pair_machine(name, addresses, code).await,
            Self::List => link.list_machines().await,
            Self::Forget(name) => link.forget_machine(name).await,
            Self::Switch { name, on } => link.switch_machine(name, on).await,
            Self::Revoke(code) => link.revoke_pairing_code(code).await,
            Self::Tailnet => link.list_tailnet().await,
            Self::PairTailnet { device, name, port } => link.pair_tailnet_device(device, name, port).await,
            Self::SetReachability(by) => link.set_reachability(by).await,
            Self::Kinds => link.list_machines().await,
            Self::SetKind { machine, kind } => link.set_kind(machine, kind).await,
        }
    }

    fn done(&self) -> Option<String> {
        match self {
            Self::Pair { name, addresses, .. } => Some(paired(name, addresses)),
            Self::Forget(name) => Some(forgot(name)),
            Self::Revoke(code) => Some(revoked(*code)),
            _ => None,
        }
    }
}

pub const THIS_MACHINE: &str = "This machine";

/// Follows the member's name. For a member with no known address.
pub const CANNOT_BE_DIALED: &str = "cannot be dialed";

pub fn kind_name(kind: MachineKind) -> &'static str {
    match kind {
        MachineKind::Controller => "controller",
        MachineKind::Worker => "worker",
        MachineKind::Both => "both",
    }
}

/// What the machine asked to set its kind answered, which is its kind as it then stands.
pub fn kind_set(machine: Option<&str>, asked: MachineKind, kind: MachineKind) -> Result<String, String> {
    let name = machine.map_or_else(|| THIS_MACHINE.to_owned(), printable_line);
    if kind != asked {
        return Err(format!("{name} could not keep the change and is still {}", a_kind(kind)));
    }
    let work = match kind {
        MachineKind::Controller => "sends work and hosts no projects",
        MachineKind::Worker => "takes delegated work and hosts no projects",
        MachineKind::Both => "sends and takes work and can host projects",
    };
    Ok(format!("{name} is {} now. It {work}.", a_kind(kind)))
}

fn a_kind(kind: MachineKind) -> &'static str {
    match kind {
        MachineKind::Controller => "a controller",
        MachineKind::Worker => "a worker",
        MachineKind::Both => "both",
    }
}

pub fn switched(name: &str, on: bool, told: u32, not_told: u32) -> String {
    let name = printable_line(name);
    if on {
        return format!("Switched on {name}: this machine links to it again.");
    }
    let tasks = |count: u32| if count == 1 { "1 task".to_owned() } else { format!("{count} tasks") };
    let were = if told == 1 { "was" } else { "were" };
    let came = match (told, not_told) {
        (0, 0) => "it is kept, its threads are not shown, and no agent here works there".to_owned(),
        (_, 0) => format!("{} delegated there {were} told to stop", tasks(told)),
        (0, _) => {
            format!("{} delegated there could not be told to stop, and may still be running there", tasks(not_told))
        }
        _ => format!(
            "{} delegated there {were} told to stop, and {not_told} could not be told to stop and may still be \
             running there",
            tasks(told)
        ),
    };
    format!("Switched off {name}: {came}.")
}

pub fn lasting(seconds: u64) -> String {
    let (days, hours, minutes) = (seconds / 86_400, seconds / 3_600 % 24, seconds / 60 % 60);
    match () {
        () if days > 0 => format!("{days}d {hours}h"),
        () if hours > 0 => format!("{hours}h {minutes}m"),
        () if minutes > 0 => format!("{minutes}m {}s", seconds % 60),
        () => format!("{seconds}s"),
    }
}

/// `at` is seconds since the Unix epoch.
pub fn clock(at: u64) -> String {
    let at = i64::try_from(at).ok().and_then(|at| jiff::Timestamp::from_second(at).ok());
    let at = at.unwrap_or(jiff::Timestamp::UNIX_EPOCH).to_zoned_datetime(jiff::tz::TimeZone::system());
    at.strftime("%Y-%m-%d %H:%M").to_string()
}

pub fn command(args: &[&str]) -> Result<(PairCommand, Option<MachineKind>), String> {
    let (args, kind) = match args {
        [_, .., "--kind"] => return Err("--kind requires controller, worker or both when pairing".to_owned()),
        [args @ .., "--kind", kind] if !args.is_empty() => (args, Some(kind.parse()?)),
        _ => (args, None),
    };
    let command = parse(args)?;
    if kind.is_some() && !command.pairs() {
        return Err("Only a pairing takes a local --kind".to_owned());
    }
    Ok((command, kind))
}

fn parse(args: &[&str]) -> Result<PairCommand, String> {
    match *args {
        ["--hub"] => Ok(PairCommand::Hub(HubAction::Status)),
        ["--create-group"] => Ok(PairCommand::Hub(HubAction::Create)),
        ["--move-hub", name] => Ok(PairCommand::Hub(HubAction::Move { name: name.into() })),
        ["--recover-hub", "--confirm"] => Ok(PairCommand::Hub(HubAction::Recover)),
        ["--join-replacement", name, link] => {
            let (addresses, code) = read_pairing_link(link)?;
            Ok(PairCommand::Hub(HubAction::Rejoin { name: name.into(), addresses, code }))
        }
        ["--allow", allowed] => Ok(PairCommand::Allow(allowed.to_owned())),
        ["--list"] => Ok(PairCommand::List),
        ["--forget", removed] => Ok(PairCommand::Forget(removed.to_owned())),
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
        ["--tailscale"] => Ok(PairCommand::Tailnet),
        ["--tailscale", ref rest @ ..] => tailnet_pairing(rest),
        [reached, address, code] if !reached.starts_with('-') => {
            // The argument is not shown: a code given where the address goes would be printed.
            let address: SocketAddr = address.parse().map_err(|_| ADDRESS_FAULT.to_owned())?;
            let code = PairingCode::read(code)?;
            Ok(PairCommand::Pair { name: reached.to_owned(), addresses: vec![address], code })
        }
        [reached, link] if !reached.starts_with('-') => {
            let (addresses, code) = read_pairing_link(link)?;
            Ok(PairCommand::Pair { name: reached.to_owned(), addresses, code })
        }
        [] => Err("choose a pairing action".to_owned()),
        [action @ ("--allow" | "--forget" | "--switch-off" | "--switch-on")] => {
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
pub fn reachability(kind: MachineKind, by: Option<ReachableBy>, listening: &[SocketAddr]) -> String {
    let addresses: Vec<_> = listening.iter().map(SocketAddr::to_string).collect();
    let listens = match addresses.is_empty() {
        true => "No listener is active. Check the daemon log and Tailscale or LITHIUM_LISTEN.".to_owned(),
        false => format!("Its daemon listens for other machines at {}.", addresses.join(", ")),
    };
    let pairing = by.map(|by| match by {
        ReachableBy::Code => "pairing requires a code",
        ReachableBy::Tailscale => "your devices signed in to Tailscale as you can pair without a code",
    });
    match pairing {
        None => format!(
            "This machine is {}. To accept connections, set lithium pair --reachable-by code or tailscale.",
            a_kind(kind)
        ),
        Some(pairing) => format!("This machine is {} and {pairing}. {listens}", a_kind(kind)),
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

fn prompt_kind() -> Result<MachineKind, String> {
    use std::io::IsTerminal;
    let choices = "controller, worker or both";
    if !std::io::stdin().is_terminal() {
        return Err(format!("choose this machine's kind with --kind followed by {choices}"));
    }
    eprintln!("How will you use this machine?");
    eprintln!("  controller   Send work only");
    eprintln!("  worker       Receive delegated work only");
    eprintln!("  both         Send and receive work");
    eprintln!("All kinds allow your Tailscale devices to pair without a code by default.");
    eprint!("This machine ({choices}): ");
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).map_err(|error| error.to_string())?;
    Ok(line.trim().parse()?)
}

async fn prepare_pairing(link: &mut Link, requested: Option<MachineKind>) -> Result<(), String> {
    let MachinesResponse::Reachability { needs_kind, kind, .. } = answered(link.read_reachability().await)? else {
        return Err(NOT_ASKED.to_owned());
    };
    let chosen = match requested {
        Some(kind) => kind,
        None if needs_kind => prompt_kind()?,
        None => kind,
    };
    if requested.is_some() || needs_kind {
        let MachinesResponse::Kind { machine: None, kind: now } = answered(link.set_kind(None, chosen).await)? else {
            return Err(NOT_ASKED.to_owned());
        };
        eprintln!("{}", kind_set(None, chosen, now)?);
    }
    Ok(())
}

pub async fn run((command, kind): (PairCommand, Option<MachineKind>), path: &Path) -> Result<String, String> {
    let mut link = Link::connect_for_machines(path).await.map_err(|error| error.to_string())?;
    if command.pairs() {
        prepare_pairing(&mut link, kind).await?;
    }
    let answer = answered(command.clone().ask(&mut link).await)?;
    match (command, answer) {
        (PairCommand::Hub(_), MachinesResponse::Hub(summary)) => Ok(summary),
        (PairCommand::Allow(name), MachinesResponse::Code { id, code, seconds, listening }) => {
            let (minutes, name) = (seconds / 60, printable_line(&name));
            let mut said =
                format!("Code {id} for {name}, good once and for {minutes} minutes:\n\n    {}\n\n", code.written());
            if listening.is_empty() {
                said += &format!(
                    "On {name}, run lithium pair with the name it is to know this machine by, an address of this \
                     machine's, and the code.\nThis daemon listens at no address yet: lithium pair --list says why, \
                     with this machine's kind and how it can be reached."
                );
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
        (command, MachinesResponse::Done) if let Some(said) = command.done() => Ok(said),
        (PairCommand::Switch { name, on }, MachinesResponse::Switched { told, not_told }) => {
            Ok(switched(&name, on, told, not_told))
        }
        (PairCommand::PairTailnet { .. }, MachinesResponse::Paired { name, address }) => Ok(paired(&name, &[address])),
        (PairCommand::SetReachability(_), MachinesResponse::Reachability { kind, by, listening, .. }) => {
            Ok(reachability(kind, by, &listening))
        }
        (PairCommand::SetKind { machine: None, kind: asked }, MachinesResponse::Kind { machine: None, kind }) => {
            let set = kind_set(None, asked, kind)?;
            match answered(link.read_reachability().await)? {
                MachinesResponse::Reachability { kind, by, listening, .. } => {
                    Ok(format!("{set}\n{}", reachability(kind, by, &listening)))
                }
                _ => Ok(set),
            }
        }
        (PairCommand::SetKind { machine, kind: asked }, MachinesResponse::Kind { machine: of, kind })
            if machine == of =>
        {
            kind_set(machine.as_deref(), asked, kind)
        }
        (PairCommand::Kinds, MachinesResponse::Machines { members, .. }) => {
            match answered(link.read_reachability().await)? {
                MachinesResponse::Reachability { needs_kind: true, .. } if members.is_empty() => {
                    Ok("This machine is local only. Choose its kind when pairing.".to_owned())
                }
                MachinesResponse::Reachability { kind, needs_kind, .. } => Ok(kinds_listed(kind, needs_kind, &members)),
                _ => Err(NOT_ASKED.to_owned()),
            }
        }
        (PairCommand::Tailnet, MachinesResponse::Tailnet(devices)) => Ok(tailnet_listed(&devices)),
        (PairCommand::List, MachinesResponse::Machines { members, dialed_at, codes }) => {
            match answered(link.read_reachability().await)? {
                MachinesResponse::Reachability { needs_kind: true, .. } if members.is_empty() => {
                    Ok("This machine is local only. Choose its kind when pairing.".to_owned())
                }
                MachinesResponse::Reachability { kind, by, listening, .. } => {
                    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_secs());
                    let unused = unused(&codes, now).map_or(String::new(), |unused| format!("{unused}\n"));
                    let reached = reachability(kind, by, &listening);
                    Ok(format!("{}\n{unused}{reached}", listed(&members, &dialed_at)))
                }
                _ => Err(NOT_ASKED.to_owned()),
            }
        }
        _ => Err(NOT_ASKED.to_owned()),
    }
}

fn kinds_listed(here: MachineKind, needs_kind: bool, members: &[Member]) -> String {
    let mut listed = if needs_kind {
        format!("Choose a kind for this machine. It currently acts as {}.", a_kind(here))
    } else {
        format!("This machine is {}.", a_kind(here))
    };
    if !members.is_empty() {
        listed += "\nThe other machines of its group, each as the group last heard it from that machine:";
        let names: Vec<String> = members.iter().map(|member| printable_line(&member.name)).collect();
        let width = names.iter().map(|name| name.chars().count()).max().unwrap_or(0);
        for (name, member) in names.iter().zip(members) {
            listed += &format!("\n    {name:width$}  {}", kind_name(member.kind));
        }
    }
    listed
}

pub fn availability(status: Availability) -> &'static str {
    match status {
        Availability::Online => "Online",
        Availability::Offline => "Offline",
        Availability::Unknown => "Unknown",
    }
}

pub fn connections(member: &Member) -> Option<String> {
    let here = member.connected.then(|| "this machine".to_owned());
    let others = member.other_links.iter().flatten().map(|name| printable_line(name));
    let names = here.into_iter().chain(others).collect::<Vec<_>>();
    (!names.is_empty()).then(|| format!("Connected to {}", names.join(", ")))
}

fn listed(members: &[Member], dialed_at: &[SocketAddr]) -> String {
    let rows: Vec<[String; 4]> = members
        .iter()
        .map(|member| {
            let addresses: Vec<String> = member.addresses.iter().map(ToString::to_string).collect();
            let addresses = if member.can_be_dialed() { addresses.join(", ") } else { CANNOT_BE_DIALED.to_owned() };
            let mut status = availability(member.availability()).to_owned();
            if let Some(links) = connections(member) {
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
            format!("    {}  for {}, expires in {left}", code.id, printable_line(&code.name))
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

#[cfg(test)]
mod tests {
    use super::{pairing_link, read_pairing_link};
    use lithium_protocol::machines::PairingCode;
    use std::net::SocketAddr;

    #[test]
    fn a_pairing_link_carries_every_address_in_order_and_reads_back_whole() {
        let code = PairingCode::from_bytes([7; 16]);
        let addresses: Vec<SocketAddr> = vec!["100.64.0.7:7300".parse().unwrap(), "192.168.1.7:7300".parse().unwrap()];
        let link = pairing_link(&addresses, &code);
        assert_eq!(link, format!("lithium://100.64.0.7:7300,192.168.1.7:7300#{}", code.written()));
        assert_eq!(read_pairing_link(&link), Ok((addresses, code.clone())));
        let one = format!("lithium://192.168.1.7:7300/#{}", code.written());
        assert_eq!(read_pairing_link(&one), Ok((vec!["192.168.1.7:7300".parse().unwrap()], code.clone())));
        assert!(read_pairing_link(&format!("lithium://192.168.1.7:7300,home#{}", code.written())).is_err());
    }
}
