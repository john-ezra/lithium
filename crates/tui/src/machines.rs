//! `lithium pair`: asks the daemon to pair this machine with another, or to show or forget its pairings, prints
//! what came of it, and exits. The daemon alone pairs and keeps the pairings. Here too is the pairing link, the one
//! string that carries an address and a code, which the interface's machines page shows and takes as this does.

use crate::fit::printable_line;
use crate::link::Link;
use lithium_protocol::machines::{MachinesAnswer, MachinesRequest, PairingCode, Side};
use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::Path;

pub const SYNOPSIS: &str = "       \
lithium pair --allow <name>
       lithium pair <name> <ip:port> <code>
       lithium pair <name> <pairing link>
       lithium pair --list
       lithium pair --forget (--reaches | --allowed) <name>";

pub const ABOUT: &str = "\
lithium pair --allow prints a code with which one other machine pairs with this one, good once and for five minutes;
this machine knows that one as <name> from then on, and allows it to reach this one. It prints a pairing link beside
it for each address the daemon listens at, which holds the address and the code. On the other machine, lithium pair
pairs with the daemon at <ip:port> with the code, or at the address of the pairing link with its code, and knows
that machine as <name>. A daemon listens for other machines at the addresses LITHIUM_LISTEN names when it starts.
--list shows the machines this one reaches and those it allows, and --forget forgets one. An interface already open
shows each change at once.";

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

/// What is said once the daemon has done `request`, if it is a pairing or a forgetting.
pub fn done(request: &MachinesRequest) -> Option<String> {
    match request {
        MachinesRequest::Pair { name, address, .. } => {
            Some(format!("Paired: this machine reaches {} at {address}.", printable_line(name)))
        }
        MachinesRequest::Forget { name, .. } => Some(format!("Forgot {}.", printable_line(name))),
        _ => None,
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
            Ok(MachinesRequest::Forget { name: forgotten.to_owned(), side: Side::Reaches })
        }
        ["--forget", "--allowed", forgotten] => {
            Ok(MachinesRequest::Forget { name: forgotten.to_owned(), side: Side::Allowed })
        }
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
                  --list, or --forget with --reaches or --allowed and a name"
            .to_owned()),
    }
}

/// Asks the daemon at `path` `request`, and returns what to print of its answer.
pub async fn run(request: MachinesRequest, path: &Path) -> Result<String, String> {
    let mut link = Link::connect_for_machines(path).await.map_err(|error| error.to_string())?;
    let answer = link.ask(&request).await.map_err(|error| error.to_string())?;
    match (request, answer) {
        (_, MachinesAnswer::Refused { reason }) => Err(reason),
        (MachinesRequest::Allow { name }, MachinesAnswer::Code { code, seconds, listening }) => {
            let (minutes, name) = (seconds / 60, printable_line(&name));
            let mut said =
                format!("A code for {name}, good once and for {minutes} minutes:\n\n    {}\n\n", code.written());
            if listening.is_empty() {
                said += &format!(
                    "On {name}, run lithium pair with the name it is to know this machine by, an address of this \
                     machine's, and the code.\nThis daemon listens at no address yet: start it with LITHIUM_LISTEN \
                     naming where other machines reach it."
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
            Ok(said)
        }
        (request, MachinesAnswer::Done) if let Some(said) = done(&request) => Ok(said),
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
            Ok(MachinesRequest::Forget { name: "Framework".to_owned(), side: Side::Allowed })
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
