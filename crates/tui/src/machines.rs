//! `lithium pair`: asks the daemon to pair this machine with another, or to show or forget its pairings, prints
//! what came of it, and exits. The daemon alone pairs and keeps the pairings.

use crate::fit::printable_line;
use crate::link::Link;
use lithium_protocol::machines::{MachinesAnswer, MachinesRequest, PairingCode, Side, TailnetDevice};
use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::Path;

pub const SYNOPSIS: &str = "       \
lithium pair --allow <name>
       lithium pair <name> <ip:port> <code>
       lithium pair --tailscale [<device> [<name>] [--one-way] [--port <port>]]
       lithium pair --list
       lithium pair --forget (--reaches | --allowed) <name>";

pub const ABOUT: &str = "\
lithium pair --allow prints a code with which one other machine pairs with this one, good once and for five minutes;
this machine knows that one as <name> from then on, and allows it to reach this one. On the other machine, lithium
pair pairs with the daemon at <ip:port> with the code, and knows that machine as <name>. A daemon listens for other
machines at the addresses LITHIUM_LISTEN names when it starts. --tailscale lists the devices on the tailnet signed in
to Tailscale as this machine's user, contacting none of them; given one of them, by its name or its address, it pairs
with it with no code, both ways, or with --one-way so that only this machine reaches it, at port 7300 or the --port
given. Each machine knows the other as its own Tailscale names it, unless this one is given <name>, or by the name it
knows it by already. --list shows the machines this one reaches and those it allows, and --forget forgets one.";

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
            Ok(MachinesRequest::Forget { name: forgotten.to_owned(), side: Side::Reaches })
        }
        ["--forget", "--allowed", forgotten] => {
            Ok(MachinesRequest::Forget { name: forgotten.to_owned(), side: Side::Allowed })
        }
        ["--tailscale"] => Ok(MachinesRequest::Tailnet),
        ["--tailscale", ref rest @ ..] => tailnet_pairing(rest),
        [reached, address, code] if !reached.starts_with('-') => {
            // The argument is not shown: a code given where the address goes would be printed.
            let address: SocketAddr = address.parse().map_err(|_| {
                "the address is not an IP address and a port, as 192.0.2.7:7300 or [2001:db8::7]:7300".to_owned()
            })?;
            let code = PairingCode::read(code)?;
            Ok(MachinesRequest::Pair { name: reached.to_owned(), address, code })
        }
        _ => Err("lithium pair takes --allow and a name, a name, an address, and a code, --list, or --forget with \
                  --reaches or --allowed and a name"
            .to_owned()),
    }
}

/// Reads the arguments after `--tailscale` that name a device to pair with.
fn tailnet_pairing(args: &[&str]) -> Result<MachinesRequest, String> {
    let (mut named, mut port, mut both_ways) = (Vec::new(), None, true);
    let mut args = args.iter();
    while let Some(&arg) = args.next() {
        match arg {
            "--one-way" => both_ways = false,
            "--port" => {
                let given = args.next().ok_or("--port needs a port")?;
                port = Some(given.parse().ok().filter(|port| *port != 0).ok_or("a port is a number from 1 to 65535")?);
            }
            flag if flag.starts_with('-') => return Err(format!("lithium pair --tailscale takes no {flag}")),
            _ => named.push(arg),
        }
    }
    match named[..] {
        [device] => Ok(MachinesRequest::PairTailnet { device: device.to_owned(), name: None, port, both_ways }),
        [device, name] => {
            Ok(MachinesRequest::PairTailnet { device: device.to_owned(), name: Some(name.to_owned()), port, both_ways })
        }
        _ => Err("lithium pair --tailscale takes a device, and the name to know it by, if any".to_owned()),
    }
}

/// Asks the daemon at `path` `request`, and returns what to print of its answer.
pub async fn run(request: MachinesRequest, path: &Path) -> Result<String, String> {
    let mut link = Link::connect_for_machines(path).await.map_err(|error| error.to_string())?;
    let answer = link.ask(&request).await.map_err(|error| error.to_string())?;
    match (request, answer) {
        (_, MachinesAnswer::Refused { reason }) => Err(reason),
        (MachinesRequest::Allow { name }, MachinesAnswer::Code { code, seconds, listening }) => {
            let minutes = seconds / 60;
            let listening = if listening.is_empty() {
                "This daemon listens at no address yet: start it with LITHIUM_LISTEN naming where other machines \
                 reach it."
                    .to_owned()
            } else {
                let addresses: Vec<_> = listening.iter().map(SocketAddr::to_string).collect();
                format!("This daemon listens for other machines at {}.", addresses.join(", "))
            };
            Ok(format!(
                "A code for {name}, good once and for {minutes} minutes:\n\n    {}\n\nOn {name}, run lithium pair \
                 with the name it is to know this machine by, an address of this machine's, and the code.\n{listening}",
                code.written(),
                name = printable_line(&name),
            ))
        }
        // An interface asks which machines its daemon reaches once, as it starts.
        (MachinesRequest::Pair { name, address, .. }, MachinesAnswer::Done) => Ok(format!(
            "Paired: this machine reaches {} at {address}. An interface already open shows it once it is started again.",
            printable_line(&name)
        )),
        (MachinesRequest::Forget { name, side: Side::Reaches }, MachinesAnswer::Done) => Ok(format!(
            "Forgot {}. An interface already open shows it until it is started again.",
            printable_line(&name)
        )),
        (MachinesRequest::Forget { name, side: Side::Allowed }, MachinesAnswer::Done) => {
            Ok(format!("Forgot {}.", printable_line(&name)))
        }
        (MachinesRequest::PairTailnet { both_ways, .. }, MachinesAnswer::Paired { name, address }) => {
            let name = printable_line(&name);
            Ok(match both_ways {
                true => format!(
                    "Paired both ways: this machine reaches {name} at {address}, and {name} reaches this machine at its \
                     Tailscale address. An interface already open on either shows the other once it is started again."
                ),
                false => format!(
                    "Paired: this machine reaches {name} at {address}. An interface already open shows it once it is \
                     started again."
                ),
            })
        }
        (MachinesRequest::Tailnet, MachinesAnswer::Tailnet { devices }) => Ok(tailnet_listed(&devices)),
        (MachinesRequest::List, MachinesAnswer::Machines { reaches, allowed }) => {
            let mut listed = "This machine reaches:".to_owned();
            for reached in &reaches {
                let addresses: Vec<_> = reached.addresses.iter().map(SocketAddr::to_string).collect();
                listed += &format!("\n    {}  {}", printable_line(&reached.name), addresses.join(", "));
            }
            listed += if reaches.is_empty() { "\n    no machine\nIt allows:" } else { "\nIt allows:" };
            for name in &allowed {
                listed += &format!("\n    {}", printable_line(name));
            }
            if allowed.is_empty() {
                listed += "\n    no machine";
            }
            Ok(listed)
        }
        _ => Err("the daemon answered with what was not asked".to_owned()),
    }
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
        listed += "\nlithium pair --tailscale <device> pairs with one, both ways.";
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
                code
            })
        );
        assert_eq!(request_of(&["--list"]), Ok(MachinesRequest::List));
        assert_eq!(
            request_of(&["--forget", "--allowed", "Framework"]),
            Ok(MachinesRequest::Forget { name: "Framework".to_owned(), side: Side::Allowed })
        );
        for wrong in [
            &["Mac mini", "the-mac.local:7300", &written][..],
            &["Mac mini", "192.0.2.7", &written],
            &["Mac mini", "192.0.2.7:7300", "ABCDE"],
            &["--allow"],
            &["--forget", "Framework"],
        ] {
            assert!(request_of(wrong).is_err(), "{wrong:?} was taken");
        }
    }
}
