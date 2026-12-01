//! `lithium pair`: asks the daemon to pair this machine with another, making it a member of this machine's group, or
//! to show the group or remove a member from it, or to show or set the group's agent links, prints what came of it,
//! and exits. The daemon alone pairs and keeps the group, and asks each member for its agent links. Here too is the
//! pairing link, the one string that carries an address and a code, which the interface's machines page shows and
//! takes as this does, and the words for agent links that the page and this share.

use crate::fit::printable_line;
use crate::link::Link;
use lithium_protocol::machines::{
    AgentLinksOf, Held, MachinesAnswer, MachinesRequest, Member, NotKnown, PairingCode, ReachableBy, TailnetDevice,
    UnusedCode,
};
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
       lithium pair --reachable-by (nobody | code | tailscale)";

pub const ABOUT: &str = "\
Paired machines are one group: each member links to each other member, and what one member adds or removes, every
member learns from it, as their daemons tell one another, at once and as each starts.
lithium pair --allow prints a code with which one other machine pairs with this one, good once and for five minutes;
it joins this machine's group, and this machine knows it as <name> from then on. It prints a pairing link beside it
for each address the daemon listens at, which holds the address and the code. On the other machine, lithium pair
pairs with the daemon at <ip:port> with the code, or at the address of the pairing link with its code, and knows
that machine as <name>. A member another member added is known here by the name that member gave it, with a number
after it where another member here has that name. --reachable-by sets which other machines can reach this one, kept
from then on over what the daemon was started with: nobody, so that its daemon listens nowhere, the group cannot dial
it, and every link another machine holds to it ends; code, so that another machine pairs with it only with a code,
and the members of its group link to it; or tailscale, so that your devices on Tailscale pair with it with no code
too. Until it is set, a daemon listens wherever LITHIUM_LISTEN names, and nowhere if it names nothing. While machines
can reach it, it listens at the addresses LITHIUM_LISTEN names, or with none named, at this machine's Tailscale
address, port 7300, and the group dials it at each of those that is a particular address.
--tailscale lists the devices on the tailnet signed in to Tailscale as this machine's user, contacting none of them;
given one of them, by its name or its address, it adds it to the group with no code, dialing it at port 7300 or the
--port given. This machine knows it as its own Tailscale names it, unless given <name>, or by the name it knows it by
already, and it knows this machine as its Tailscale names this one. --list shows each other member, with where the
group dials it, or, last, that it lets no machine in where nothing here can reach it, whether it is switched off,
whether its agent link is on, and when a link last stood between it and this machine, then where the group dials this
machine, then each code not yet used, by its number, with the time it has left, then how this machine can be reached
and where its daemon listens. --forget removes a member from the group, for every member: each link to it ends, and
it keeps a group of itself alone. --switch-off keeps a member, by its name, and links nothing here to it: each task
delegated there from this machine is told to stop, and it says how many, its threads are not shown, and no agent here
works there, until --switch-on, with nothing paired anew.
--agents shows the group's agent links, each that is on as an arrow from the machine whose agents may start work to
the machine they may start work on: this machine's, and each other member's as that member says when its daemon is
asked now, or why they are not known. A member that lets no machine in is not asked, and is named only where an
arrow points at it. --agents-on turns on the agent link to a member, by its name, or to this machine, --here,
which lets the agents of the machine that keeps it work there: delegate tasks there, read its threads, and ask what
runs there. It is this machine's own, or, with --from, that member's, which its daemon is asked to turn. A machine
that comes to be a member has each of its own off. --agents-off turns it off, so that its agents start no more work
there, and a task delegated there already runs to its end.
--revoke takes back the code of that number, so that no machine can pair with it. An interface already open shows
each change at once.";

/// What a pairing link begins with.
const LINK_SCHEME: &str = "lithium://";

/// Why a typed address is none.
pub const ADDRESS_FAULT: &str = "the address is not an IP address and a port, as 192.0.2.7:7300 or [2001:db8::7]:7300";

/// The pairing link of `code` at `address`, an address of the daemon that made it: the one string that carries both,
/// as T3 Code's pairing link carries its host and its one-time token, and nothing else, no name among it. It is
/// `lithium://`, the address, `#`, and the code as it is shown, as `lithium://192.0.2.7:7300#ABCDE-FGHJK-...`.
pub fn pairing_link(address: SocketAddr, code: &PairingCode) -> String {
    format!("{LINK_SCHEME}{address}#{}", code.written())
}

/// Whether `typed` is written as a pairing link, rather than as an address alone.
pub fn is_pairing_link(typed: &str) -> bool {
    typed.trim().starts_with(LINK_SCHEME)
}

/// The address and the code the pairing link `typed` carries, or why it carries none. The words never hold what was
/// typed, which holds the code.
pub fn read_pairing_link(typed: &str) -> Result<(SocketAddr, PairingCode), String> {
    let carried = typed.trim().strip_prefix(LINK_SCHEME).and_then(|carried| carried.split_once('#'));
    let Some((address, code)) = carried else {
        return Err("a pairing link is lithium://, an address, #, and a code".to_owned());
    };
    let address = address.trim_end_matches('/').parse().map_err(|_| ADDRESS_FAULT.to_owned())?;
    Ok((address, PairingCode::read(code)?))
}

/// What is said once the daemon has paired over Tailscale, keeping the device as `name`, dialed at `address`.
pub fn paired(name: &str, address: SocketAddr) -> String {
    format!("Paired: {} is in this machine's group, dialed at {address}.", printable_line(name))
}

/// What is said once the daemon has done `request`, if it is a pairing or a removal.
pub fn done(request: &MachinesRequest) -> Option<String> {
    match request {
        MachinesRequest::Pair { name, address, .. } => Some(paired(name, *address)),
        MachinesRequest::Forget { name } => Some(format!(
            "Removed {} from the group, for every machine in it: it keeps a group of itself alone.",
            printable_line(name)
        )),
        MachinesRequest::Revoke { code } => Some(format!("Revoked code {code}: no machine can pair with it.")),
        _ => None,
    }
}

/// What the machines page and `--agents` call this machine.
pub const THIS_MACHINE: &str = "This machine";

/// What the machines page and `pair` say of a member this machine cannot reach, in words that follow its name.
pub const LETS_NO_MACHINE_IN: &str = "lets no machine in";

/// Whether this machine can reach `member`: the group knows where to dial it, and it does not say it listens nowhere.
/// One switched off here, or that is dialable and does not answer, still can, as T3 Code keeps an environment it is
/// not connected to, where one that lets no machine in is only a client that reaches in.
pub fn can_reach(member: &Member) -> bool {
    member.can_be_dialed() && !member.listens_nowhere
}

/// Why a member's agent links are not known, `why`, in words that follow "not known: ".
pub fn not_known(why: NotKnown) -> &'static str {
    match why {
        NotKnown::SwitchedOff => "switched off here",
        NotKnown::CannotBeDialed => "cannot be dialed",
        NotKnown::NoAnswer => "did not answer",
        NotKnown::Earlier => "runs an earlier Lithium",
    }
}

/// What came of turning the agent link to `to`, a member by its name or this machine where `None`, on or off, as
/// `row`, that of the machine that keeps it, answered: how it stands now, or why that is not known.
pub fn agent_link_set(row: &AgentLinksOf, to: Option<&str>, on: bool) -> Result<String, String> {
    let from = row.machine.as_deref().map(printable_line);
    let named = to.map_or_else(|| "this machine".to_owned(), printable_line);
    let agents = from.as_ref().map_or_else(|| "Agents here".to_owned(), |from| format!("Agents on {from}"));
    let links = match &row.held {
        Held::Known { links } => links,
        Held::NotKnown { why } => {
            let from = from.unwrap_or_else(|| "this machine".to_owned());
            return Err(match why {
                NotKnown::NoAnswer => {
                    format!("{from} did not answer, so how its agent link stands is not known: ask it again")
                }
                NotKnown::Earlier => format!("{from} runs an earlier Lithium, whose agent links are set on it alone"),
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

/// What `--agents` prints of `machines`, the group's agent links, this machine's first, and of `in_only`, the members
/// this machine cannot reach, which were not asked: an arrow for each link that is on, from the machine whose agents
/// start work to the one they may work on, by the first and then by the second in the order of `machines` and then of
/// `in_only`, then a line for each machine that links to none, or whose links are not known, and why, which for a
/// member of `in_only` is only where an arrow points at it, as the machines page draws it a box only then.
fn agent_links_listed(machines: &[AgentLinksOf], in_only: &[String]) -> String {
    let named = |machine: &Option<String>| machine.as_deref().map_or_else(|| THIS_MACHINE.to_owned(), printable_line);
    let mut listed =
        "Agent links: the agents of the machine before an arrow may start work on the machine after it.".to_owned();
    let targets: Vec<Option<String>> =
        machines.iter().map(|row| row.machine.clone()).chain(in_only.iter().cloned().map(Some)).collect();
    let mut pointed_at = Vec::new();
    for row in machines {
        let Held::Known { links } = &row.held else { continue };
        for to in &targets {
            if links.iter().any(|link| link.to == *to && link.on) {
                listed += &format!("\n    {} → {}", named(&row.machine), named(to));
                pointed_at.push(to);
            }
        }
    }
    for row in machines {
        match &row.held {
            Held::Known { links } if !links.iter().any(|link| link.on) => {
                listed += &format!("\n    {} links to no machine.", named(&row.machine));
            }
            Held::Known { .. } => {}
            Held::NotKnown { why } => {
                listed += &format!("\n    {}'s links are not known: {}.", named(&row.machine), not_known(*why));
            }
        }
    }
    for name in in_only.iter().filter(|name| pointed_at.iter().any(|to| to.as_ref() == Some(*name))) {
        listed += &format!("\n    {}'s links are not known: {LETS_NO_MACHINE_IN}.", printable_line(name));
    }
    listed
}

/// What came of switching the machine `name` on, or off, which told it to stop `told` tasks delegated there and could
/// not tell it to stop `not_told` more.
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

/// How long `seconds` is, in its two largest units, as 4m 12s.
pub fn lasting(seconds: u64) -> String {
    let (days, hours, minutes) = (seconds / 86_400, seconds / 3_600 % 24, seconds / 60 % 60);
    match () {
        () if days > 0 => format!("{days}d {hours}h"),
        () if hours > 0 => format!("{hours}h {minutes}m"),
        () if minutes > 0 => format!("{minutes}m {}s", seconds % 60),
        () => format!("{seconds}s"),
    }
}

/// The time `at`, in seconds since the Unix epoch, by this machine's clock, to the minute, as the schedules say a time.
pub fn clock(at: u64) -> String {
    let at = i64::try_from(at).ok().and_then(|at| jiff::Timestamp::from_second(at).ok());
    let at = at.unwrap_or(jiff::Timestamp::UNIX_EPOCH).to_zoned_datetime(jiff::tz::TimeZone::system());
    at.strftime("%Y-%m-%d %H:%M").to_string()
}

/// Reads the arguments after `pair`.
pub fn request(args: impl IntoIterator<Item = OsString>) -> Result<MachinesRequest, String> {
    let args = args
        .into_iter()
        .map(|arg| arg.into_string().map_err(|_| "an argument is not UTF-8".to_owned()))
        .collect::<Result<Vec<_>, _>>()?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["--allow", allowed] => Ok(MachinesRequest::Allow { name: allowed.to_owned() }),
        ["--list"] => Ok(MachinesRequest::List),
        ["--forget", removed] => Ok(MachinesRequest::Forget { name: removed.to_owned() }),
        ["--reachable-by", by] => Ok(MachinesRequest::SetReachability { by: reachable_by(by)? }),
        ["--switch-off", switched] => Ok(MachinesRequest::Switch { name: switched.to_owned(), on: false }),
        ["--switch-on", switched] => Ok(MachinesRequest::Switch { name: switched.to_owned(), on: true }),
        ["--agents"] => Ok(MachinesRequest::AgentLinks { machine: None }),
        [turn @ ("--agents-on" | "--agents-off"), ref rest @ ..] => agent_link(turn == "--agents-on", rest),
        ["--revoke", number] => {
            let code = number.parse().map_err(|_| "lithium pair --revoke takes a code's number, as --list shows it")?;
            Ok(MachinesRequest::Revoke { code })
        }
        ["--tailscale"] => Ok(MachinesRequest::Tailnet),
        ["--tailscale", ref rest @ ..] => tailnet_pairing(rest),
        [reached, address, code] if !reached.starts_with('-') => {
            // The argument is not shown: a code given where the address goes would be printed.
            let address: SocketAddr = address.parse().map_err(|_| ADDRESS_FAULT.to_owned())?;
            let code = PairingCode::read(code)?;
            Ok(MachinesRequest::Pair { name: reached.to_owned(), address, code })
        }
        [reached, link] if !reached.starts_with('-') => {
            let (address, code) = read_pairing_link(link)?;
            Ok(MachinesRequest::Pair { name: reached.to_owned(), address, code })
        }
        _ => Err("lithium pair takes --allow and a name, a name, an address, and a code, a name and a pairing link, \
                  --tailscale, --list, --forget and a name, --switch-off or --switch-on \
                  and a name, --agents, --agents-on or --agents-off and a name or --here, and --from and a name, if \
                  any, --revoke and a code's number, or --reachable-by and nobody, code, or tailscale"
            .to_owned()),
    }
}

/// The setting the word after `--reachable-by` names.
fn reachable_by(word: &str) -> Result<ReachableBy, String> {
    match word {
        "nobody" => Ok(ReachableBy::Nobody),
        "code" => Ok(ReachableBy::Code),
        "tailscale" => Ok(ReachableBy::Tailscale),
        _ => Err("lithium pair --reachable-by takes nobody, code, or tailscale".to_owned()),
    }
}

/// What is said of how this machine can be reached, `by`, its daemon listening at `listening`.
pub fn reachability(by: ReachableBy, listening: &[SocketAddr]) -> String {
    let addresses: Vec<_> = listening.iter().map(SocketAddr::to_string).collect();
    let listens = match addresses.is_empty() {
        true => "Its daemon listens at no address yet.".to_owned(),
        false => format!("Its daemon listens for other machines at {}.", addresses.join(", ")),
    };
    match by {
        ReachableBy::Nobody => {
            "This machine can be reached by no other machine: its daemon listens nowhere.".to_owned()
        }
        ReachableBy::Code => format!(
            "This machine can be reached by code only: another machine pairs with it with a code, and the members \
             of its group link to it. {listens}"
        ),
        ReachableBy::Tailscale => format!(
            "This machine can be reached by your devices on Tailscale, which pair with it with no code, and by code. \
             {listens}"
        ),
    }
}

/// Reads the arguments after `--agents-on`, where `on`, or `--agents-off`: the machine the link is to, by its name or
/// `--here`, and the member that keeps it, `--from` and its name, or this machine where none is given.
fn agent_link(on: bool, args: &[&str]) -> Result<MachinesRequest, String> {
    let once = "lithium pair --agents-on and --agents-off take one machine to link to, and --from once";
    // The machine the link is to, `None` within for this machine, and the member that keeps it.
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
    Ok(MachinesRequest::SetAgentLink { from, to, on })
}

/// Reads the arguments after `--tailscale` that name a device to pair with.
fn tailnet_pairing(args: &[&str]) -> Result<MachinesRequest, String> {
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
    Ok(MachinesRequest::PairTailnet { device: device.to_owned(), name, port })
}

/// Asks the daemon at `path` `request`, and returns what to print of its answer.
pub async fn run(request: MachinesRequest, path: &Path) -> Result<String, String> {
    let mut link = Link::connect_for_machines(path).await.map_err(|error| error.to_string())?;
    let answer = link.ask(&request).await.map_err(|error| error.to_string())?;
    match (request, answer) {
        (_, MachinesAnswer::Refused { reason }) => Err(reason),
        (MachinesRequest::Allow { name }, MachinesAnswer::Code { id, code, seconds, listening }) => {
            let (minutes, name) = (seconds / 60, printable_line(&name));
            let mut said =
                format!("Code {id} for {name}, good once and for {minutes} minutes:\n\n    {}\n\n", code.written());
            if listening.is_empty() {
                said += &format!(
                    "On {name}, run lithium pair with the name it is to know this machine by, an address of this \
                     machine's, and the code.\nThis daemon listens at no address yet: lithium pair --list says how \
                     this machine can be reached, and lithium pair --reachable-by code has it listen."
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
        (request, MachinesAnswer::Done) if let Some(said) = done(&request) => Ok(said),
        (MachinesRequest::Switch { name, on }, MachinesAnswer::Switched { told, not_told }) => {
            Ok(switched(&name, on, told, not_told))
        }
        (MachinesRequest::PairTailnet { .. }, MachinesAnswer::Paired { name, address }) => Ok(paired(&name, address)),
        (MachinesRequest::SetReachability { .. }, MachinesAnswer::Reachability { by, listening }) => {
            Ok(reachability(by, &listening))
        }
        (MachinesRequest::Tailnet, MachinesAnswer::Tailnet { devices, .. }) => Ok(tailnet_listed(&devices)),
        (MachinesRequest::AgentLinks { machine: None }, MachinesAnswer::AgentLinks(here)) if here.machine.is_none() => {
            let members = match link.ask(&MachinesRequest::List).await.map_err(|error| error.to_string())? {
                MachinesAnswer::Machines { members, .. } => members,
                MachinesAnswer::Refused { reason } => return Err(reason),
                _ => return Err("the daemon answered with what was not asked".to_owned()),
            };
            let (reached, in_only): (Vec<Member>, Vec<Member>) = members.into_iter().partition(can_reach);
            let mut machines = vec![here];
            machines.extend(members_agent_links(&reached, path).await?);
            let in_only: Vec<String> = in_only.into_iter().map(|member| member.name).collect();
            Ok(agent_links_listed(&machines, &in_only))
        }
        (MachinesRequest::SetAgentLink { from, to, on }, MachinesAnswer::AgentLinks(row)) if row.machine == from => {
            agent_link_set(&row, to.as_deref(), on)
        }
        (MachinesRequest::List, MachinesAnswer::Machines { members, dialed_at, codes }) => {
            match link.ask(&MachinesRequest::Reachability).await.map_err(|error| error.to_string())? {
                MachinesAnswer::Reachability { by, listening } => {
                    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_secs());
                    let unused = unused(&codes, now).map_or(String::new(), |unused| format!("{unused}\n"));
                    Ok(format!("{}\n{unused}{}", listed(&members, &dialed_at), reachability(by, &listening)))
                }
                MachinesAnswer::Refused { reason } => Err(reason),
                _ => Err("the daemon answered with what was not asked".to_owned()),
            }
        }
        _ => Err("the daemon answered with what was not asked".to_owned()),
    }
}

/// The agent links of each of `members`, in order, as the daemon at `path` answers for each: every member asked at
/// once, each over a connection of its own, so that one slow to answer holds up no other.
async fn members_agent_links(members: &[Member], path: &Path) -> Result<Vec<AgentLinksOf>, String> {
    let mut asking = tokio::task::JoinSet::new();
    for (at, member) in members.iter().enumerate() {
        let (path, machine) = (path.to_owned(), Some(member.name.clone()));
        asking.spawn(async move {
            let mut link = Link::connect_for_machines(&path).await?;
            Ok::<_, std::io::Error>((at, link.ask(&MachinesRequest::AgentLinks { machine }).await?))
        });
    }
    let mut rows = vec![None; members.len()];
    while let Some(asked) = asking.join_next().await {
        match asked.map_err(|error| error.to_string())?.map_err(|error| error.to_string())? {
            (at, MachinesAnswer::AgentLinks(row)) if row.machine.as_ref() == Some(&members[at].name) => {
                rows[at] = Some(row);
            }
            (_, MachinesAnswer::Refused { reason }) => return Err(reason),
            _ => return Err("the daemon answered with what was not asked".to_owned()),
        }
    }
    Ok(rows.into_iter().flatten().collect())
}

/// What `--list` prints of `members`, one to a line, in columns, those this machine cannot reach last, and of
/// `dialed_at`, where the group dials this machine.
fn listed(members: &[Member], dialed_at: &[SocketAddr]) -> String {
    let rows: Vec<[String; 3]> = members
        .iter()
        .filter(|member| can_reach(member))
        .chain(members.iter().filter(|member| !can_reach(member)))
        .map(|member| {
            let addresses: Vec<String> = member.addresses.iter().map(ToString::to_string).collect();
            let addresses = if can_reach(member) { addresses.join(", ") } else { LETS_NO_MACHINE_IN.to_owned() };
            let mut stands = String::new();
            if member.off {
                stands += "switched off, ";
            }
            stands += if member.agent_link { "agent link on" } else { "agent link off" };
            // As T3 Code's list of its sessions says of each client, in its words.
            let last = match (member.connected, member.last_connected) {
                (true, _) => "connected now".to_owned(),
                (false, last) => format!("last connected {}", last.map_or_else(|| "never".to_owned(), clock)),
            };
            stands += &format!(", {last}");
            [printable_line(&member.name), addresses, stands]
        })
        .collect();
    let width = |column: usize| rows.iter().map(|row| row[column].chars().count()).max().unwrap_or(0);
    let (names, addresses) = (width(0), width(1));
    let mut listed = "This machine's group holds:".to_owned();
    for row in &rows {
        let line = format!("    {:names$}  {:addresses$}  {}", row[0], row[1], row[2]);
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

/// What `--list` prints of `codes`, those not yet used, at `now`, in seconds since the Unix epoch, one to a line, by
/// the number `--revoke` takes; nothing where none is good still.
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

/// What `--tailscale` prints of `devices`: one to a line, in columns.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn request_of(args: &[&str]) -> Result<MachinesRequest, String> {
        request(args.iter().map(OsString::from))
    }

    #[test]
    fn the_command_takes_names_literal_addresses_and_a_code() {
        let code = PairingCode::from_bytes([7; 16]);
        let written = code.written();

        assert_eq!(request_of(&["--allow", "Framework"]), Ok(MachinesRequest::Allow { name: "Framework".to_owned() }));
        assert_eq!(
            request_of(&["Mac mini", "[2001:db8::7]:7300", &written]),
            Ok(MachinesRequest::Pair {
                name: "Mac mini".to_owned(),
                address: "[2001:db8::7]:7300".parse().unwrap(),
                code: code.clone()
            })
        );
        let link = pairing_link("[2001:db8::7]:7300".parse().unwrap(), &code);
        assert_eq!(
            request_of(&["Mac mini", &link]),
            Ok(MachinesRequest::Pair {
                name: "Mac mini".to_owned(),
                address: "[2001:db8::7]:7300".parse().unwrap(),
                code
            })
        );
        assert_eq!(request_of(&["--list"]), Ok(MachinesRequest::List));
        assert_eq!(
            request_of(&["--forget", "Framework"]),
            Ok(MachinesRequest::Forget { name: "Framework".to_owned() })
        );
        for wrong in [
            &["Mac mini", "the-mac.local:7300", &written][..],
            &["Mac mini", "192.0.2.7", &written],
            &["Mac mini", "192.0.2.7:7300", "ABCDE"],
            &["Mac mini", "192.0.2.7:7300"],
            &["Mac mini", &link.replace('#', "")],
            &["--allow"],
            &["--forget"],
        ] {
            assert!(request_of(wrong).is_err(), "{wrong:?} was taken");
        }
    }
}
