//! What every app says of pairing and of the group's machines, shared by the machines page and `lithium pair`: the
//! pairing link, which carries the code, how a member stands, and what came of each change. A name goes into these
//! words as the app shows it: each app makes it printable on one line first.

use crate::daemons::MachinesListed;
use crate::data::{Availability, MachineKind, Member, PairingCode, PairingGoal, PairingPlan};
use crate::keys::Command;
use crate::response::Response;
use crate::response::machines::MachinesResponse;
use crate::welcome::Setup;
pub use lithium_protocol::machines::{ADDRESS_FAULT, PairingLink, is_pairing_link, read_pairing_link};
use std::net::SocketAddr;

pub fn available(command: Command, group: Option<&MachinesListed>) -> bool {
    match command {
        Command::FormGroup | Command::JoinGroup => group.is_none_or(crate::home::joining),
        Command::Pair | Command::CreatePairingLink => true,
        _ => false,
    }
}

/// A member that admitted us need not host any projects. On joining, home can place a new thread from
/// the whole group's catalogue. Forming a group with an empty host can continue straight to adding a project.
pub(crate) fn after_pairing(plan: &PairingPlan, name: String) -> Option<Setup> {
    match plan.goal {
        PairingGoal::Add => None,
        PairingGoal::Join => Some(Setup::Later),
        PairingGoal::FormHere | PairingGoal::FormThere if plan.kind == MachineKind::Worker => Some(Setup::Later),
        PairingGoal::FormHere | PairingGoal::FormThere => Some(if plan.peer_kind() == MachineKind::Both {
            Setup::Workspace(Some(name))
        } else if plan.kind == MachineKind::Both {
            Setup::Workspace(None)
        } else {
            Setup::Later
        }),
    }
}

/// `lithium://`, the addresses between commas, `#`, and the code as shown, as
/// `lithium://100.64.0.7:7300,192.168.1.7:7300#ABCDE-FGHJK-...`. It carries no name.
pub fn pairing_link(addresses: &[SocketAddr], code: &PairingCode) -> String {
    code.link(addresses)
}

pub fn paired(name: &str) -> String {
    format!("Paired: {name} is in this machine's group.")
}

pub fn forgot(name: &str) -> String {
    format!("Removed {name} from the group, for every machine in it: it keeps a group of itself alone.")
}

/// What a phone reads to pair: the link, and as a QR code as well where it is `drawn`, which only a terminal can show.
pub fn phone_invitation(link: &str, drawn: bool) -> String {
    let code = if drawn { lithium_remote::qr::drawn(link) } else { None };
    match code {
        Some(code) => format!(
            "Scan this with the phone's camera, or open the link below it on the phone:\n\n{code}\n    {link}\n"
        ),
        None => format!("Open this link on the phone:\n\n    {link}\n"),
    }
}

/// Of a phone of this machine, or of the member named.
pub fn forgot_phone(name: &str, machine: Option<&str>) -> String {
    match machine {
        None => {
            format!("Removed the phone {name}. Its connection has ended, and it must be paired again to work here.")
        }
        Some(machine) => format!(
            "Removed the phone {name} from {machine}. Its connection has ended, and it must be paired again to work there."
        ),
    }
}

pub fn revoked(code: u64) -> String {
    format!("Revoked code {code}: nothing can pair with it.")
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

pub const THIS_MACHINE: &str = "This machine";

/// A hub can approve a role while the target or another member is offline.
pub fn kind_set(name: Option<&str>, asked: MachineKind, kind: MachineKind) -> Result<String, String> {
    let name = name.unwrap_or(THIS_MACHINE);
    if kind != asked {
        return Err(format!("{name} could not keep the change and is still {}", a_kind(kind)));
    }
    let work = match kind {
        MachineKind::Controller => "sends work and hosts no projects",
        MachineKind::Worker => "takes delegated work and hosts no projects",
        MachineKind::Both => "sends and takes work and can host projects",
    };
    Ok(format!("{name} is set to {}. It {work}.", a_kind(kind)))
}

pub fn a_kind(kind: MachineKind) -> &'static str {
    match kind {
        MachineKind::Controller => "a controller",
        MachineKind::Worker => "a worker",
        MachineKind::Both => "both",
    }
}

pub fn switched(name: &str, on: bool, told: u32, not_told: u32) -> String {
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

pub fn availability(status: Availability) -> &'static str {
    match status {
        Availability::Online => "Online",
        Availability::Offline => "Offline",
        Availability::Unknown => "Unknown",
    }
}

/// Which machines the member holds a link to, each name as `shown` shows it.
pub fn connections(member: &Member, shown: impl Fn(&str) -> String) -> Option<String> {
    let here = member.connected.then(|| "this machine".to_owned());
    let others = member.other_links.iter().flatten().map(|name| shown(name));
    let names = here.into_iter().chain(others).collect::<Vec<_>>();
    (!names.is_empty()).then(|| format!("Connected to {}", names.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::{PairingLink, pairing_link, read_pairing_link};
    use crate::data::PairingCode;
    use std::net::SocketAddr;

    #[test]
    fn a_pairing_link_carries_every_address_in_order_and_reads_back_whole() {
        let code = PairingCode::from_bytes([7; 16]);
        let addresses: Vec<SocketAddr> = vec!["100.64.0.7:7300".parse().unwrap(), "192.168.1.7:7300".parse().unwrap()];
        let link = pairing_link(&addresses, &code);
        assert_eq!(link, format!("lithium://100.64.0.7:7300,192.168.1.7:7300#{}", code.written()));
        assert_eq!(
            read_pairing_link(&link),
            Ok(PairingLink { address: addresses[0], alternates: vec![addresses[1]], code: code.clone() })
        );
        let one = format!("lithium://192.168.1.7:7300/#{}", code.written());
        assert_eq!(
            read_pairing_link(&one),
            Ok(PairingLink { address: addresses[1], alternates: vec![], code: code.clone() })
        );
        assert!(read_pairing_link(&format!("lithium://192.168.1.7:7300,home#{}", code.written())).is_err());
    }
}
