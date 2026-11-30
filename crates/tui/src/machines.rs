//! `lithium pair`: asks the daemon to pair this machine with another, or to show or forget its pairings, prints
//! what came of it, and exits. The daemon alone pairs and keeps the pairings. Here too is the pairing link, the one
//! string that carries an address and a code, which the interface's machines page shows and takes as this does.

use crate::fit::printable_line;
use crate::link::Link;
use lithium_protocol::machines::{
    Linked, MachinesAnswer, MachinesRequest, PairingCode, ReachableBy, Side, TailnetDevice, UnusedCode, Ways,
};
use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub const SYNOPSIS: &str = "       \
lithium pair --allow <name>
       lithium pair <name> <ip:port> <code>
       lithium pair <name> <pairing link>
       lithium pair --tailscale [<device> [<name>] [--both-ways | --back-only] [--port <port>]]
       lithium pair --list
       lithium pair --forget (--reaches | --allowed) <name>
       lithium pair (--switch-off | --switch-on) <name>
       lithium pair (--agents-on | --agents-off) <name>
       lithium pair --revoke <number>
       lithium pair --reachable-by (nobody | code | tailscale)";

pub const ABOUT: &str = "\
lithium pair --allow prints a code with which one other machine pairs with this one, good once and for five minutes;
this machine knows that one as <name> from then on, and allows it to reach this one. It prints a pairing link beside
it for each address the daemon listens at, which holds the address and the code. On the other machine, lithium pair
pairs with the daemon at <ip:port> with the code, or at the address of the pairing link with its code, and knows
that machine as <name>. --reachable-by sets which other machines can reach this one, kept from then on over what
the daemon was started with: nobody, so that its daemon listens nowhere and every link another machine holds to it
ends; code, so that another machine pairs with it only with a code, and those it allows link to it; or tailscale, so
that your devices on Tailscale pair with it with no code too. Until it is set, a daemon listens wherever LITHIUM_LISTEN
names, and nowhere if it names nothing. While machines can reach it, it listens at the addresses LITHIUM_LISTEN names,
or with none named, at this machine's Tailscale address, port 7300.
--tailscale lists the devices on the tailnet signed in to Tailscale as this machine's user, contacting none of them;
given one of them, by its name or its address, it links this machine to it with no code, at port 7300 or the --port
given, so that this machine reaches it; with --both-ways it also links that machine back, so that it reaches this one
too, and with --back-only it links that machine back alone. Each machine knows the other as its own Tailscale names
it, unless this one is given <name>, or by the name it knows it by already. --list shows each machine this one is
linked with, and which ways, with when one that may reach this machine last connected to it, then each code not yet
used, by its number, with the time it has left, then how this machine can be reached and where its daemon listens,
and --forget forgets one way: --reaches, so this machine no longer reaches it, or --allowed, so it can no longer reach
this one. --switch-off keeps a machine this one reaches, by its name, and links nothing to it: each task delegated
there from this machine is told to stop, and it says how many, its threads are not shown, and no agent here works
there, until --switch-on, with nothing paired anew. --agents-on turns on the agent link of a machine this one
reaches, by its name, which lets this machine's agents work there: delegate tasks there, read its threads, and ask
what runs there. A machine this one comes to reach has it off. --agents-off turns it off, so that agents here start
no more work there, and a task delegated there already runs to its end. --list says which agent links are on.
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

/// What is said once the daemon has paired over Tailscale, linking `ways`, keeping the device as `name`, dialed at
/// `address`.
pub fn paired(ways: Ways, name: &str, address: SocketAddr) -> String {
    let name = printable_line(name);
    match ways {
        Ways::There => format!("Linked: this machine reaches {name} at {address}."),
        Ways::Back => format!("Linked back: {name} reaches this machine at its Tailscale address."),
        Ways::Both => format!(
            "Linked both ways: this machine reaches {name} at {address}, and {name} reaches this machine at its \
             Tailscale address."
        ),
    }
}

/// What is said once the daemon has done `request`, if it is a pairing or a forgetting.
pub fn done(request: &MachinesRequest) -> Option<String> {
    match request {
        MachinesRequest::Pair { name, address, .. } => {
            Some(format!("Paired: this machine reaches {} at {address}.", printable_line(name)))
        }
        MachinesRequest::Forget { name, side, both_ways } => {
            let name = printable_line(name);
            Some(match (side, both_ways) {
                (_, true) => {
                    format!("Forgot {name}: this machine no longer reaches it, and it can no longer reach this one.")
                }
                (Side::Reaches, false) => format!("This machine no longer reaches {name}."),
                (Side::Allowed, false) => format!("{name} can no longer reach this machine."),
            })
        }
        MachinesRequest::Revoke { code } => Some(format!("Revoked code {code}: no machine can pair with it.")),
        MachinesRequest::SetAgentLink { name, on: true } => {
            Some(format!("Agents here may work on {} now.", printable_line(name)))
        }
        MachinesRequest::SetAgentLink { name, on: false } => Some(format!(
            "Agents here may no longer start work on {}: a task delegated there already runs to its end.",
            printable_line(name)
        )),
        _ => None,
    }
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

/// Which ways `linked` is linked with this machine, in a few words.
pub fn direction(linked: &Linked) -> &'static str {
    match (&linked.reaches, &linked.allowed) {
        (Some(_), Some(_)) => "both ways",
        (Some(_), None) => "this → it",
        (None, _) => "it → this",
    }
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
        ["--forget", "--reaches", forgotten] => {
            Ok(MachinesRequest::Forget { name: forgotten.to_owned(), side: Side::Reaches, both_ways: false })
        }
        ["--forget", "--allowed", forgotten] => {
            Ok(MachinesRequest::Forget { name: forgotten.to_owned(), side: Side::Allowed, both_ways: false })
        }
        ["--reachable-by", by] => Ok(MachinesRequest::SetReachability { by: reachable_by(by)? }),
        ["--switch-off", switched] => Ok(MachinesRequest::Switch { name: switched.to_owned(), on: false }),
        ["--switch-on", switched] => Ok(MachinesRequest::Switch { name: switched.to_owned(), on: true }),
        ["--agents-on", linked] => Ok(MachinesRequest::SetAgentLink { name: linked.to_owned(), on: true }),
        ["--agents-off", linked] => Ok(MachinesRequest::SetAgentLink { name: linked.to_owned(), on: false }),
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
                  --tailscale, --list, --forget with --reaches or --allowed and a name, --switch-off or --switch-on \
                  and a name, --agents-on or --agents-off and a name, --revoke and a code's number, or --reachable-by \
                  and nobody, code, or tailscale"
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
            "This machine can be reached by code only: another machine pairs with it with a code, and those it \
             allows link to it. {listens}"
        ),
        ReachableBy::Tailscale => format!(
            "This machine can be reached by your devices on Tailscale, which pair with it with no code, and by code. \
             {listens}"
        ),
    }
}

/// Reads the arguments after `--tailscale` that name a device to pair with.
fn tailnet_pairing(args: &[&str]) -> Result<MachinesRequest, String> {
    let (mut named, mut port, mut ways) = (Vec::new(), None, None);
    let mut args = args.iter();
    while let Some(&arg) = args.next() {
        let mut take = |taken| match ways.replace(taken) {
            Some(_) => Err("lithium pair --tailscale takes one of --both-ways and --back-only".to_owned()),
            None => Ok(()),
        };
        match arg {
            "--both-ways" => take(Ways::Both)?,
            "--back-only" => take(Ways::Back)?,
            "--port" => {
                let given = args.next().ok_or("--port needs a port")?;
                port = Some(given.parse().ok().filter(|port| *port != 0).ok_or("a port is a number from 1 to 65535")?);
            }
            flag if flag.starts_with('-') => return Err(format!("lithium pair --tailscale takes no {flag}")),
            _ => named.push(arg),
        }
    }
    let ways = ways.unwrap_or(Ways::There);
    let (device, name) = match named[..] {
        [device] => (device, None),
        [device, name] => (device, Some(name.to_owned())),
        _ => return Err("lithium pair --tailscale takes a device, and the name to know it by, if any".to_owned()),
    };
    Ok(MachinesRequest::PairTailnet { device: device.to_owned(), name, port, ways, known: None })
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
        (MachinesRequest::PairTailnet { ways, .. }, MachinesAnswer::Paired { name, address }) => {
            Ok(paired(ways, &name, address))
        }
        (MachinesRequest::SetReachability { .. }, MachinesAnswer::Reachability { by, listening }) => {
            Ok(reachability(by, &listening))
        }
        (MachinesRequest::Tailnet, MachinesAnswer::Tailnet { devices, .. }) => Ok(tailnet_listed(&devices)),
        (MachinesRequest::List, MachinesAnswer::Machines { machines, codes }) => {
            match link.ask(&MachinesRequest::Reachability).await.map_err(|error| error.to_string())? {
                MachinesAnswer::Reachability { by, listening } => {
                    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_secs());
                    let unused = unused(&codes, now).map_or(String::new(), |unused| format!("{unused}\n"));
                    Ok(format!("{}\n{unused}{}", listed(&machines), reachability(by, &listening)))
                }
                MachinesAnswer::Refused { reason } => Err(reason),
                _ => Err("the daemon answered with what was not asked".to_owned()),
            }
        }
        _ => Err("the daemon answered with what was not asked".to_owned()),
    }
}

/// What `--list` prints of `machines`, one to a line, in columns.
fn listed(machines: &[Linked]) -> String {
    let rows: Vec<[String; 3]> = machines
        .iter()
        .map(|linked| {
            let addresses = linked.reaches.iter().flat_map(|reached| reached.addresses.iter().map(ToString::to_string));
            let mut direction = direction(linked).to_owned();
            // The name `--forget --allowed` takes, where it is not the one shown.
            if let (Some(reached), Some(allowed)) = (&linked.reaches, linked.allowed_as())
                && reached.name != allowed
            {
                direction += &format!(", reaching this one as {}", printable_line(allowed));
            }
            if linked.is_off() {
                direction += ", switched off";
            }
            if let Some(reached) = &linked.reaches {
                direction += if reached.agent_link { ", agent link on" } else { ", agent link off" };
            }
            // As T3 Code's list of its sessions says of each client, in its words.
            if let Some(allowed) = &linked.allowed {
                let last = allowed.last_connected.map_or_else(|| "never".to_owned(), clock);
                direction += &format!(", last connected {last}");
            }
            [printable_line(linked.name()), addresses.collect::<Vec<_>>().join(", "), direction]
        })
        .collect();
    let width = |column: usize| rows.iter().map(|row| row[column].chars().count()).max().unwrap_or(0);
    let (names, addresses) = (width(0), width(1));
    let mut listed = "This machine is linked with:".to_owned();
    for row in &rows {
        let line = format!("    {:names$}  {:addresses$}  {}", row[0], row[1], row[2]);
        listed += &format!("\n{}", line.trim_end());
    }
    if rows.is_empty() {
        listed += "\n    no machine";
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
        let reached = device.reached.as_ref().map(|name| format!("paired, as {}", printable_line(name)));
        let line =
            format!("    {:names$}  {:addresses$}  {:7}  {}", row[0], row[1], row[2], reached.unwrap_or_default());
        listed += &format!("\n{}", line.trim_end());
    }
    if devices.is_empty() {
        listed += "\n    no device";
    } else {
        listed += "\nlithium pair --tailscale <device> links this machine to one, and --both-ways links it back too.";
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
            request_of(&["--forget", "--allowed", "Framework"]),
            Ok(MachinesRequest::Forget { name: "Framework".to_owned(), side: Side::Allowed, both_ways: false })
        );
        for wrong in [
            &["Mac mini", "the-mac.local:7300", &written][..],
            &["Mac mini", "192.0.2.7", &written],
            &["Mac mini", "192.0.2.7:7300", "ABCDE"],
            &["Mac mini", "192.0.2.7:7300"],
            &["Mac mini", &link.replace('#', "")],
            &["--allow"],
            &["--forget", "Framework"],
        ] {
            assert!(request_of(wrong).is_err(), "{wrong:?} was taken");
        }
    }
}
