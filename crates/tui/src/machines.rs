//! The daemon alone pairs and keeps the group; `lithium pair` only asks it. The pairing link and the words for agent
//! links here are shared with the machines page.

use crate::fit::printable_line;
use lithium_client::data::{
    AgentLinksState, MachineAgentLinks, MachineKind, Member, PairingCode, ReachableBy, TailnetDevice,
    UnknownLinksReason, UnusedCode,
};
use lithium_client::link::Link;
use lithium_client::response::Response;
use lithium_client::response::machines::MachinesResponse;
use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub const SYNOPSIS: &str = "       \
lithium pair --allow <name>
       lithium pair <name> <ip:port> <code>
       lithium pair <name> <pairing link>
       lithium pair --tailscale [<device> [<name>] [--port <port>]]
       lithium pair --list
       lithium pair --forget <name>
       lithium pair (--switch-off | --switch-on) <name>
       lithium pair --agents
       lithium pair (--agents-on | --agents-off) (<name> | --here) [--from <name>]
       lithium pair --revoke <number>
       lithium pair --kind
       lithium pair --kind (controller | worker | both) [--of <name>]
       lithium pair --reachable-by (code | tailscale)";

pub const ABOUT: &str = "\
Paired machines are one group: each member links to each other member, and what one member adds or removes, every
member learns from it, as their daemons tell one another, at once and as each starts.
lithium pair --allow prints a code with which one other machine pairs with this one, good once and for five minutes;
it joins this machine's group, and this machine knows it as <name> from then on. It prints a pairing link beside it
for each address the daemon listens at, which holds the address and the code. On the other machine, lithium pair
pairs with the daemon at <ip:port> with the code, or at the address of the pairing link with its code, and knows
that machine as <name>. A member another member added is known here by the name that member gave it, with a number
after it where another member here has that name. --kind shows what each machine of the group is for, this machine
as its daemon keeps it and each other member as the group last heard it from that machine. Given a kind, it sets this
machine's, or with --of, that member's, which its daemon is asked to set: controller, for a machine that is sat at and
sends work, so that its daemon listens nowhere, every link another machine holds to it ends, no agent may be delegated
to it, and a new thread starts on another machine unless this one is picked; worker, for a machine that takes work and
sends none, so that the agents of every other machine of the group may work on it with no agent link to turn on, its
own agents work on no other machine, a new thread starts on it only where it is picked, and it is left out where the
machines a thread could run on are listed; or both, which every machine is until set otherwise, so that it sends and
takes work, and listens again as it did. A controller, which nothing can dial, is changed only on itself.
--reachable-by sets how another machine pairs with this one, kept from then on over what the daemon was started with:
code, so that it pairs only with a code; or tailscale, so that your devices on Tailscale pair with it with no code
too. Until it is set, a daemon listens wherever LITHIUM_LISTEN names, taking pairings as tailscale does, and nowhere
if it names nothing. While machines can reach it, it listens at the addresses LITHIUM_LISTEN names, or with none
named, at this machine's Tailscale address, port 7300, and the group dials it at each of those that is a particular
address.
--tailscale lists the devices on the tailnet signed in to Tailscale as this machine's user, contacting none of them;
given one of them, by its name or its address, it adds it to the group with no code, dialing it at port 7300 or the
--port given. This machine knows it as its own Tailscale names it, unless given <name>, or by the name it knows it by
already, and it knows this machine as its Tailscale names this one. --list shows each other member, with its kind,
where the group dials it, or, last, that it cannot be dialed, whether it is switched off, whether its agent link is
on, and when a link last stood between it and this machine, then where the group dials this machine, then each code
not yet used, by its number, with the time it has left, then this machine's kind, how it can be reached, and where
its daemon listens. --forget removes a member from the group, for every member: each link to it ends, and
it keeps a group of itself alone. --switch-off keeps a member, by its name, and links nothing here to it: each task
delegated there from this machine is told to stop, and it says how many, its threads are not shown, and no agent here
works there, until --switch-on, with nothing paired anew. The switch is this machine's alone: the member can still link
to this machine, until it switches this one off in turn.
--agents shows the group's agent links, each that is on as an arrow from the machine whose agents may start work to
the machine they may start work on: this machine's, and each other member's as that member says when its daemon is
asked now, or why they are not known. A member that cannot be dialed is not asked, and is named only where an arrow
points at it. Where the kinds of two machines decide the link between them it is no switch, and is not turned on or
off: no arrow points at a controller or out of a worker, and one points at a worker from every other machine that is
not a worker. What was last set for such a link is kept, and holds again once the kinds leave it a switch. --agents-on
turns on the agent link to a member, by its name, or to this machine, --here, which lets the agents of the machine
that keeps it work there: delegate tasks there, read its threads, and ask what runs there. It is this machine's own,
or, with --from, that member's, which its daemon is asked to turn. A machine that comes to be a member has each of its
own off.
--agents-off turns it off, so that its agents start no more work there, and a task delegated there already runs to its
end.
--revoke takes back the code of that number, so that no machine can pair with it. An interface already open shows
each change at once.";

const LINK_SCHEME: &str = "lithium://";

pub const ADDRESS_FAULT: &str = "the address is not an IP address and a port, as 192.0.2.7:7300 or [2001:db8::7]:7300";

/// `lithium://`, the address, `#`, and the code as shown, as `lithium://192.0.2.7:7300#ABCDE-FGHJK-...`. It carries no
/// name.
pub fn pairing_link(address: SocketAddr, code: &PairingCode) -> String {
    format!("{LINK_SCHEME}{address}#{}", code.written())
}

pub fn is_pairing_link(typed: &str) -> bool {
    typed.trim().starts_with(LINK_SCHEME)
}

/// The error never holds what was typed, which holds the code.
pub fn read_pairing_link(typed: &str) -> Result<(SocketAddr, PairingCode), String> {
    let carried = typed.trim().strip_prefix(LINK_SCHEME).and_then(|carried| carried.split_once('#'));
    let Some((address, code)) = carried else {
        return Err("a pairing link is lithium://, an address, #, and a code".to_owned());
    };
    let address = address.trim_end_matches('/').parse().map_err(|_| ADDRESS_FAULT.to_owned())?;
    Ok((address, PairingCode::read(code)?))
}

pub fn paired(name: &str, address: SocketAddr) -> String {
    format!("Paired: {} is in this machine's group, dialed at {address}.", printable_line(name))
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
    Allow(String),
    Pair {
        name: String,
        address: SocketAddr,
        code: PairingCode,
    },
    List,
    Forget(String),
    Switch {
        name: String,
        on: bool,
    },
    /// Of every machine in the group.
    AgentLinks,
    SetAgentLink {
        from: Option<String>,
        to: Option<String>,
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
    async fn ask(self, link: &mut Link) -> Response {
        match self {
            Self::Allow(name) => link.make_pairing_code(name).await,
            Self::Pair { name, address, code } => link.pair_machine(name, address, code).await,
            Self::List => link.list_machines().await,
            Self::Forget(name) => link.forget_machine(name).await,
            Self::Switch { name, on } => link.switch_machine(name, on).await,
            Self::AgentLinks => link.read_agent_links(None).await,
            Self::SetAgentLink { from, to, on } => link.set_agent_link(from, to, on).await,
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
            Self::Pair { name, address, .. } => Some(paired(name, *address)),
            Self::Forget(name) => Some(forgot(name)),
            Self::Revoke(code) => Some(revoked(*code)),
            _ => None,
        }
    }
}

pub const THIS_MACHINE: &str = "This machine";

/// Follows the member's name. As a controller, and a member that never said where it listens.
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
    let controller = format!(
        "{name} is a controller now: its daemon listens nowhere, each link another machine held to it has ended, and \
         no agent may be delegated to it."
    );
    match (kind == asked, kind, machine) {
        (false, ..) => Err(format!("{name} could not keep the change, and is still {}", a_kind(kind))),
        (true, MachineKind::Controller, None) => {
            Ok(format!("{controller} A new thread starts on another machine of its group unless this one is picked."))
        }
        (true, MachineKind::Controller, Some(_)) => {
            Ok(format!("{controller} Its kind is changed from now on only on {name} itself."))
        }
        (true, MachineKind::Worker, _) => Ok(format!(
            "{name} is a worker now: the agents of every other machine of its group may work on it, with no agent \
             link to turn on, its own agents work on no other machine, and a new thread starts on it only where it \
             is picked."
        )),
        (true, MachineKind::Both, _) => Ok(format!(
            "{name} is both now: it sends and takes work, and listens as it did. Each agent link into it and out of \
             it is a switch again, as it was last set."
        )),
    }
}

fn a_kind(kind: MachineKind) -> &'static str {
    match kind {
        MachineKind::Controller => "a controller",
        MachineKind::Worker => "a worker",
        MachineKind::Both => "both",
    }
}

/// Follows "not known: ".
pub fn not_known(why: UnknownLinksReason) -> &'static str {
    match why {
        UnknownLinksReason::SwitchedOff => "switched off here",
        UnknownLinksReason::CannotBeDialed => CANNOT_BE_DIALED,
        UnknownLinksReason::NoAnswer => "did not answer",
        UnknownLinksReason::Earlier => "runs an earlier Lithium",
    }
}

pub fn agent_link_set(row: &MachineAgentLinks, to: Option<&str>, on: bool) -> Result<String, String> {
    let from = row.machine.as_deref().map(printable_line);
    let named = to.map_or_else(|| "this machine".to_owned(), printable_line);
    let agents = from.as_ref().map_or_else(|| "Agents here".to_owned(), |from| format!("Agents on {from}"));
    let links = match &row.held {
        AgentLinksState::Known { links } => links,
        AgentLinksState::NotKnown { why } => {
            let from = from.unwrap_or_else(|| "this machine".to_owned());
            return Err(match why {
                UnknownLinksReason::NoAnswer => {
                    format!("{from} did not answer, so how its agent link stands is not known: ask it again")
                }
                UnknownLinksReason::Earlier => {
                    format!("{from} runs an earlier Lithium, whose agent links are set on it alone")
                }
                why => {
                    format!("{from} was not asked, as it is {}", not_known(*why).replace(" here", " on this machine"))
                }
            });
        }
    };
    match links.iter().find(|link| link.to.as_deref() == to).map(|link| link.on) {
        Some(true) => Ok(format!("{agents} may work on {named} now.")),
        Some(false) if !on => {
            Ok(format!("{agents} may no longer start work on {named}: a task delegated there already runs to its end."))
        }
        Some(false) => Ok(format!("{agents} still may not work on {named}.")),
        None => Err("the daemon answered without that agent link".to_owned()),
    }
}

/// A member of `in_only` gets a line only where an arrow points at it, matching the machines page, which draws it a box
/// only then.
fn agent_links_listed(machines: &[MachineAgentLinks], in_only: &[String]) -> String {
    let named = |machine: &Option<String>| machine.as_deref().map_or_else(|| THIS_MACHINE.to_owned(), printable_line);
    let mut listed =
        "Agent links: the agents of the machine before an arrow may start work on the machine after it.".to_owned();
    let targets: Vec<Option<String>> =
        machines.iter().map(|row| row.machine.clone()).chain(in_only.iter().cloned().map(Some)).collect();
    let mut pointed_at = Vec::new();
    for row in machines {
        let AgentLinksState::Known { links } = &row.held else { continue };
        for to in &targets {
            if links.iter().any(|link| link.to == *to && link.on) {
                listed += &format!("\n    {} → {}", named(&row.machine), named(to));
                pointed_at.push(to);
            }
        }
    }
    for row in machines {
        match &row.held {
            AgentLinksState::Known { links } if !links.iter().any(|link| link.on) => {
                listed += &format!("\n    {} links to no machine.", named(&row.machine));
            }
            AgentLinksState::Known { .. } => {}
            AgentLinksState::NotKnown { why } => {
                listed += &format!("\n    {}'s links are not known: {}.", named(&row.machine), not_known(*why));
            }
        }
    }
    for name in in_only.iter().filter(|name| pointed_at.iter().any(|to| to.as_ref() == Some(*name))) {
        listed += &format!("\n    {}'s links are not known: {CANNOT_BE_DIALED}.", printable_line(name));
    }
    listed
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

pub fn command(args: impl IntoIterator<Item = OsString>) -> Result<PairCommand, String> {
    let args = args
        .into_iter()
        .map(|arg| arg.into_string().map_err(|_| "an argument is not UTF-8".to_owned()))
        .collect::<Result<Vec<_>, _>>()?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["--allow", allowed] => Ok(PairCommand::Allow(allowed.to_owned())),
        ["--list"] => Ok(PairCommand::List),
        ["--forget", removed] => Ok(PairCommand::Forget(removed.to_owned())),
        ["--reachable-by", by] => Ok(PairCommand::SetReachability(reachable_by(by)?)),
        ["--kind"] => Ok(PairCommand::Kinds),
        ["--kind", kind] => Ok(PairCommand::SetKind { machine: None, kind: kind_named(kind)? }),
        ["--kind", kind, "--of", name] => {
            Ok(PairCommand::SetKind { machine: Some(name.to_owned()), kind: kind_named(kind)? })
        }
        ["--switch-off", switched] => Ok(PairCommand::Switch { name: switched.to_owned(), on: false }),
        ["--switch-on", switched] => Ok(PairCommand::Switch { name: switched.to_owned(), on: true }),
        ["--agents"] => Ok(PairCommand::AgentLinks),
        [turn @ ("--agents-on" | "--agents-off"), ref rest @ ..] => agent_link(turn == "--agents-on", rest),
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
            Ok(PairCommand::Pair { name: reached.to_owned(), address, code })
        }
        [reached, link] if !reached.starts_with('-') => {
            let (address, code) = read_pairing_link(link)?;
            Ok(PairCommand::Pair { name: reached.to_owned(), address, code })
        }
        _ => Err("lithium pair takes --allow and a name, a name, an address, and a code, a name and a pairing link, \
                  --tailscale, --list, --forget and a name, --switch-off or --switch-on \
                  and a name, --agents, --agents-on or --agents-off and a name or --here, and --from and a name, if \
                  any, --revoke and a code's number, --kind, and controller, worker, or both, and --of and a name, if \
                  any, or --reachable-by and code or tailscale"
            .to_owned()),
    }
}

fn reachable_by(word: &str) -> Result<ReachableBy, String> {
    match word {
        "code" => Ok(ReachableBy::Code),
        "tailscale" => Ok(ReachableBy::Tailscale),
        "nobody" => Err("lithium pair --reachable-by takes code or tailscale: a machine no other machine reaches is \
                         a controller, which lithium pair --kind controller makes it"
            .to_owned()),
        _ => Err("lithium pair --reachable-by takes code or tailscale".to_owned()),
    }
}

fn kind_named(word: &str) -> Result<MachineKind, String> {
    match word {
        "controller" => Ok(MachineKind::Controller),
        "worker" => Ok(MachineKind::Worker),
        "both" => Ok(MachineKind::Both),
        _ => Err("lithium pair --kind takes controller, worker, or both".to_owned()),
    }
}

/// `by` is `None` where it was never set and the daemon was started with no place to listen.
pub fn reachability(kind: MachineKind, by: Option<ReachableBy>, listening: &[SocketAddr]) -> String {
    let addresses: Vec<_> = listening.iter().map(SocketAddr::to_string).collect();
    let listens = match addresses.is_empty() {
        true => "Its daemon listens at no address yet.".to_owned(),
        false => format!("Its daemon listens for other machines at {}.", addresses.join(", ")),
    };
    let reached = by.map(|by| match by {
        ReachableBy::Code => {
            "by code only: another machine pairs with it with a code, and the members of its group link to it"
        }
        ReachableBy::Tailscale => "by your devices on Tailscale, which pair with it with no code, and by code",
    });
    let controller = "This machine is a controller: its daemon listens nowhere, so no other machine reaches it, and no \
                      agent may be delegated to it.";
    match (kind, reached) {
        (MachineKind::Controller, None) => controller.to_owned(),
        (MachineKind::Controller, Some(reached)) => format!("{controller} Made both, it can be reached {reached}."),
        (MachineKind::Worker | MachineKind::Both, None) => format!(
            "This machine is {}, and has been given nowhere to listen, so no other machine can reach it yet: lithium \
             pair --reachable-by has it listen.",
            a_kind(kind)
        ),
        (MachineKind::Worker | MachineKind::Both, Some(reached)) => {
            format!("This machine is {}, and can be reached {reached}. {listens}", a_kind(kind))
        }
    }
}

fn agent_link(on: bool, args: &[&str]) -> Result<PairCommand, String> {
    let once = "lithium pair --agents-on and --agents-off take one machine to link to, and --from once";
    // `None` within `to` means this machine.
    let (mut to, mut from): (Option<Option<String>>, Option<String>) = (None, None);
    let mut args = args.iter();
    while let Some(&arg) = args.next() {
        let again = match arg {
            "--from" => from.replace(args.next().ok_or("--from needs the name of a member")?.to_string()).is_some(),
            "--here" => to.replace(None).is_some(),
            flag if flag.starts_with('-') => {
                return Err(format!("lithium pair --agents-on and --agents-off take no {flag}"));
            }
            name => to.replace(Some(name.to_owned())).is_some(),
        };
        if again {
            return Err(once.to_owned());
        }
    }
    let to = to.ok_or("lithium pair --agents-on and --agents-off take the name of a member, or --here")?;
    Ok(PairCommand::SetAgentLink { from, to, on })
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
            flag if flag.starts_with('-') => return Err(format!("lithium pair --tailscale takes no {flag}")),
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

pub async fn run(command: PairCommand, path: &Path) -> Result<String, String> {
    let mut link = Link::connect_for_machines(path).await.map_err(|error| error.to_string())?;
    let answer = answered(command.clone().ask(&mut link).await)?;
    match (command, answer) {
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
                let links: Vec<_> =
                    listening.iter().map(|address| format!("    {}", pairing_link(*address, &code))).collect();
                let addresses: Vec<_> = listening.iter().map(SocketAddr::to_string).collect();
                said += &format!(
                    "On {name}, run lithium pair with the name it is to know this machine by and {}, which holds an \
                     address of this machine's and the code:\n\n{}\n\nor with an address of this machine's and the \
                     code.\nThis daemon listens for other machines at {}.",
                    if links.len() == 1 { "this pairing link" } else { "one of these pairing links" },
                    links.join("\n"),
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
        (PairCommand::PairTailnet { .. }, MachinesResponse::Paired { name, address }) => Ok(paired(&name, address)),
        (PairCommand::SetReachability(_), MachinesResponse::Reachability { kind, by, listening }) => {
            Ok(reachability(kind, by, &listening))
        }
        (PairCommand::SetKind { machine: None, kind: asked }, MachinesResponse::Kind { machine: None, kind }) => {
            let set = kind_set(None, asked, kind)?;
            match answered(link.read_reachability().await)? {
                MachinesResponse::Reachability { kind, by, listening } if kind != MachineKind::Controller => {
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
                MachinesResponse::Reachability { kind, .. } => Ok(kinds_listed(kind, &members)),
                _ => Err(NOT_ASKED.to_owned()),
            }
        }
        (PairCommand::Tailnet, MachinesResponse::Tailnet(devices)) => Ok(tailnet_listed(&devices)),
        (PairCommand::AgentLinks, MachinesResponse::AgentLinks(here)) if here.machine.is_none() => {
            let members = match answered(link.list_machines().await)? {
                MachinesResponse::Machines { members, .. } => members,
                _ => return Err(NOT_ASKED.to_owned()),
            };
            let (reached, in_only): (Vec<Member>, Vec<Member>) = members.into_iter().partition(Member::can_be_dialed);
            let mut machines = vec![here];
            machines.extend(members_agent_links(&reached, path).await?);
            let in_only: Vec<String> = in_only.into_iter().map(|member| member.name).collect();
            Ok(agent_links_listed(&machines, &in_only))
        }
        (PairCommand::SetAgentLink { from, to, on }, MachinesResponse::AgentLinks(row)) if row.machine == from => {
            agent_link_set(&row, to.as_deref(), on)
        }
        (PairCommand::List, MachinesResponse::Machines { members, dialed_at, codes }) => {
            match answered(link.read_reachability().await)? {
                MachinesResponse::Reachability { kind, by, listening } => {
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

/// Every member is asked at once, each over a connection of its own, so that one slow to answer holds up no other.
async fn members_agent_links(members: &[Member], path: &Path) -> Result<Vec<MachineAgentLinks>, String> {
    let mut asking = tokio::task::JoinSet::new();
    for (at, member) in members.iter().enumerate() {
        let (path, machine) = (path.to_owned(), Some(member.name.clone()));
        asking.spawn(async move {
            let mut link = Link::connect_for_machines(&path).await?;
            Ok::<_, std::io::Error>((at, link.read_agent_links(machine).await))
        });
    }
    let mut rows = vec![None; members.len()];
    while let Some(asked) = asking.join_next().await {
        let (at, response) = asked.map_err(|error| error.to_string())?.map_err(|error| error.to_string())?;
        match answered(response)? {
            MachinesResponse::AgentLinks(row) if row.machine.as_ref() == Some(&members[at].name) => {
                rows[at] = Some(row)
            }
            _ => return Err(NOT_ASKED.to_owned()),
        }
    }
    Ok(rows.into_iter().flatten().collect())
}

fn kinds_listed(here: MachineKind, members: &[Member]) -> String {
    let mut listed = format!("This machine is {}.", a_kind(here));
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

fn listed(members: &[Member], dialed_at: &[SocketAddr]) -> String {
    let rows: Vec<[String; 4]> = members
        .iter()
        .filter(|member| member.can_be_dialed())
        .chain(members.iter().filter(|member| !member.can_be_dialed()))
        .map(|member| {
            let addresses: Vec<String> = member.addresses.iter().map(ToString::to_string).collect();
            let addresses = if member.can_be_dialed() { addresses.join(", ") } else { CANNOT_BE_DIALED.to_owned() };
            let mut stands = String::new();
            if member.off {
                stands += "switched off, ";
            }
            stands += if member.agent_link { "agent link on" } else { "agent link off" };
            let last = match (member.connected, member.last_connected) {
                (true, _) => "connected now".to_owned(),
                (false, last) => format!("last connected {}", last.map_or_else(|| "never".to_owned(), clock)),
            };
            stands += &format!(", {last}");
            [printable_line(&member.name), kind_name(member.kind).to_owned(), addresses, stands]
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
            true => "\nThe group dials this machine nowhere it knows of.".to_owned(),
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
    } else {
        listed += "\nlithium pair --tailscale <device> adds one to the group.";
    }
    listed
}
