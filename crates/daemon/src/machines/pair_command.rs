//! A machine without either app can manage its group over SSH. The running
//! local daemon owns the pending requests, codes and group identity.
use crate::local_daemon::LocalDaemon;
use lithium_protocol::machines::{ACCESS_WORDS, removed_word};
use lithium_protocol::machines::{
    AccessAsked, HubAction, MachineAccess, MachinesAnswer, MachinesRequest, PHONES, PairedPhone, PairingRequest,
    ReachableBy, WorkSwitches,
};
use std::ffi::OsString;
use std::io::IsTerminal;
use std::process::ExitCode;

const HELP: &str = "\
Usage: lithiumd pair <action>

  --requests                     List incoming Tailscale requests
  --approve <id> [--as <access>] Approve a pending request and its access
  --allow <name> [--as <access>] Create a one-use link valid for five minutes
  --revoke <number>              Revoke an unused link
  --reachable-by code|tailscale  Require a link or also accept pairing requests
  --lan on|off                   Listen on a trusted local network
  --hub                          Show the current hub and what needs attention
  --access <access> [--of <name>]
                                 Set the access here or of another machine
  --move-hub <name>              Transfer this hub to another machine with full access
  --recover-hub --confirm        Replace a lost group from this machine
  --join-replacement <name> <link>
                                 Leave the old group and join its replacement
  --forget <name>                Remove a machine from the group
  --phone [<name>]               Show a phone a one-use link, also as a QR code
  --phones                       List paired phones
  --forget-phone <name>          Remove a phone and end its connection

<access> is limited or full. Full access has two work switches, each on or off:
--run-threads, whether the machine runs your threads, and --take-work, whether
agents on other machines may work on it. A switch you leave out keeps what the
machine has, and starts on for a machine that has none yet.

New members default to limited. Only grant full access to machines you trust
with the group's conversations, files and terminals.";

pub fn command(args: impl Iterator<Item = OsString>) -> ExitCode {
    let args: Result<Vec<_>, _> = args.map(OsString::into_string).collect();
    let result = args.map_err(|_| "Expected text arguments.".to_owned()).and_then(|args| {
        let words: Vec<_> = args.iter().map(String::as_str).collect();
        if matches!(words.as_slice(), [] | ["--help" | "-h"]) {
            return Ok(HELP.into());
        }
        lithium_protocol::refuse_unread_settings().map_err(|error| error.to_string())?;
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(super::said)?;
        runtime.block_on(run(&words))
    });
    match result {
        Ok(output) => {
            println!("{output}");
            ExitCode::SUCCESS
        }
        Err(reason) => {
            eprintln!("lithiumd pair: {reason}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: &[&str]) -> Result<String, String> {
    let Some((mut daemon, _, hello)) = LocalDaemon::connect(&lithium_local::local_socket_path()).await? else {
        return Err("Start lithiumd on this machine first.".into());
    };
    if !hello.is_compatible() {
        return Err("Update and restart the local daemon first.".into());
    }
    let (args, switches) = AccessAsked::switches(args);
    let (args, chosen) = match args.as_slice() {
        ["--kind", ..] | [.., "--kind", _] => return Err(removed_word("--kind").into()),
        ["--approve" | "--allow", _, "--as", access] => (&args[..2], Some(AccessAsked::read(access, &switches)?)),
        ["--access", access, of @ ..] => (of, Some(AccessAsked::read(access, &switches)?)),
        _ if !switches.is_empty() => return Err(ACCESS_WORDS.into()),
        _ => (&args[..], None),
    };
    // What the command grants where it names no access, and what it says it granted.
    let mut access = MachineAccess::Limited;
    let mut approving = None;
    let request = match (args, chosen) {
        (["--hub"], None) => MachinesRequest::Hub { action: HubAction::Status },
        ([] | ["--of", _], Some(asked)) => {
            let machine = args.get(1).map(|name| (*name).to_owned());
            access = asked.settle(kept_switches(&mut daemon, machine.as_deref(), asked).await?);
            MachinesRequest::SetAccess { machine, access }
        }
        (["--move-hub", name], None) => MachinesRequest::Hub { action: HubAction::Move { name: (*name).into() } },
        (["--recover-hub", "--confirm"], None) => MachinesRequest::Hub { action: HubAction::Recover },
        (["--join-replacement", name, link], None) => {
            MachinesRequest::Hub { action: HubAction::join_replacement(name, link)? }
        }
        (["--requests"], None) => MachinesRequest::List,
        (["--forget", name], None) => MachinesRequest::Forget { name: (*name).into() },
        (["--approve", id], chosen) => {
            let request = pending(&mut daemon, id.parse().map_err(|_| "Expected a request number.")?).await?;
            access = match (chosen, request.joining_as) {
                // It asked for its work switches along with its access, and the approver may name others.
                (Some(asked), _) => asked.settle(request.requested.map_or(WorkSwitches::BOTH, MachineAccess::work)),
                // An invitation into the caller's group offers no access to choose: the caller keeps its own.
                (None, Some(_)) => request.asked(),
                (None, None) => MachineAccess::Limited,
            };
            let id = request.id;
            approving = Some(request);
            MachinesRequest::Approve { id, access }
        }
        (["--allow", name], chosen) => {
            access = chosen.map_or(MachineAccess::Limited, |asked| asked.settle(WorkSwitches::BOTH));
            MachinesRequest::Allow { name: (*name).into(), access }
        }
        (["--phone"], None) => MachinesRequest::AllowPhone { machine: None, name: None },
        (["--phone", name], None) => MachinesRequest::AllowPhone { machine: None, name: Some((*name).into()) },
        (["--phones"], None) => MachinesRequest::Phones { machine: None, known: None },
        (["--forget-phone", name], None) => MachinesRequest::ForgetPhone { machine: None, name: (*name).into() },
        (["--revoke", id], None) => {
            MachinesRequest::Revoke { machine: None, code: id.parse().map_err(|_| "Expected a code number.")? }
        }
        (["--lan", enabled @ ("on" | "off")], None) => MachinesRequest::SetLan { enabled: *enabled == "on" },
        (["--reachable-by", "tailscale"], None) => MachinesRequest::SetReachability { by: ReachableBy::Tailscale },
        (["--reachable-by", "code"], None) => MachinesRequest::SetReachability { by: ReachableBy::Code },
        _ => return Err("Unexpected arguments. Run lithiumd pair --help.".into()),
    };
    let action = args.first().copied().unwrap_or_default();
    if request.concerns_phones() && !hello.supports(PHONES) {
        return Err("Update and restart the local daemon first.".into());
    }
    match daemon.ask(request).await? {
        MachinesAnswer::Refused { reason } | MachinesAnswer::Unreachable { reason } => Err(reason),
        MachinesAnswer::Hub { summary } => Ok(summary),
        MachinesAnswer::Machines { pairing_requests, .. } => Ok(requests(pairing_requests)),
        MachinesAnswer::Access { machine, access } => {
            let name = machine.as_deref().unwrap_or("This machine").replace(char::is_control, " ");
            let set = format!("{name} has {}.", access.described().to_lowercase());
            Ok(with_status(&mut daemon, set).await)
        }
        MachinesAnswer::Done if action == "--forget" => {
            Ok(with_status(&mut daemon, "Removed the machine from the group.".to_owned()).await)
        }
        MachinesAnswer::Done if action == "--revoke" => Ok("Link revoked.".into()),
        MachinesAnswer::Done if action == "--forget-phone" => Ok("Phone removed.".into()),
        MachinesAnswer::Phones { phones, .. } => Ok(phones_listed(&phones)),
        MachinesAnswer::Done if let Some(request) = approving => Ok(request.approved_as(access)),
        MachinesAnswer::Code { id, code, listening, .. } => {
            if listening.is_empty() {
                return Err("No listening address. Run lithiumd pair --reachable-by tailscale or lithiumd pair --lan on, then create a new link.".into());
            }
            if action == "--phone" {
                let link = code.phone_link(&listening);
                let drawn = std::io::stdout().is_terminal().then(|| lithium_remote::qr::drawn(&link)).flatten();
                let drawn = drawn.map_or(String::new(), |drawn| format!("{drawn}\n"));
                return Ok(format!("One-use link {id} for a phone, valid for five minutes\n\n{drawn}{link}"));
            }
            let grants = access.described().to_lowercase();
            Ok(format!("One-use link {id}, valid for five minutes, grants {grants}\n{}", code.link(&listening)))
        }
        MachinesAnswer::Reachability { listening, .. } => Ok(if listening.is_empty() {
            "Network setting saved. No listening address is available.".into()
        } else {
            "Network setting saved.".into()
        }),
        _ => Err("Unexpected reply from the local daemon.".into()),
    }
}

fn phones_listed(phones: &[PairedPhone]) -> String {
    if phones.is_empty() {
        return "No paired phones.".into();
    }
    let line = |phone: &PairedPhone| format!("{} ({})", phone.name, phone.device).replace(char::is_control, " ");
    phones.iter().map(line).collect::<Vec<_>>().join("\n")
}

/// The work switches `machine` has, or this one where `None`, for a command that grants full access and leaves one
/// out. A machine the group does not hold is the daemon's to refuse.
async fn kept_switches(
    daemon: &mut LocalDaemon,
    machine: Option<&str>,
    asked: AccessAsked,
) -> Result<WorkSwitches, String> {
    if !asked.leaves_a_switch() {
        return Ok(WorkSwitches::BOTH);
    }
    let request = if machine.is_some() { MachinesRequest::List } else { MachinesRequest::Reachability };
    match (daemon.ask(request).await?, machine) {
        (MachinesAnswer::Reachability { access, .. }, None) => Ok(access.work()),
        (MachinesAnswer::Machines { members, .. }, Some(name)) => {
            Ok(members.iter().find(|member| member.name == name).map_or(WorkSwitches::BOTH, |m| m.access.work()))
        }
        (MachinesAnswer::Refused { reason } | MachinesAnswer::Unreachable { reason }, _) => Err(reason),
        _ => Err("Unexpected reply from the local daemon.".into()),
    }
}

/// The request `id` names, as the daemon lists it now.
async fn pending(daemon: &mut LocalDaemon, id: u32) -> Result<PairingRequest, String> {
    match daemon.ask(MachinesRequest::List).await? {
        MachinesAnswer::Machines { pairing_requests, .. } => pairing_requests
            .into_iter()
            .find(|request| request.id == id)
            .ok_or_else(|| super::approval::NO_REQUEST.into()),
        MachinesAnswer::Refused { reason } | MachinesAnswer::Unreachable { reason } => Err(reason),
        _ => Err("Unexpected reply from the local daemon.".into()),
    }
}

async fn with_status(daemon: &mut LocalDaemon, mut notice: String) -> String {
    if let Ok(MachinesAnswer::Hub { summary }) = daemon.ask(MachinesRequest::Hub { action: HubAction::Status }).await {
        notice.push('\n');
        notice.push_str(&summary);
    }
    notice
}

fn requests(requests: Vec<PairingRequest>) -> String {
    if requests.is_empty() {
        return "No pending Tailscale requests.".into();
    }
    requests
        .into_iter()
        .map(|request| {
            let name = request.name.replace(char::is_control, " ");
            let mut line = format!("{}  {name}", request.id);
            // An invitation names the access offered here. The other access it carries is the caller's own.
            let said = |access: MachineAccess| access.described().to_lowercase();
            match (request.joining_as, request.approved, request.requested) {
                (Some(offered), approved, _) => {
                    line += &format!(" wants this machine to join its group with {}", said(offered));
                    line += if approved.is_some() { " · approved" } else { "" };
                }
                (None, Some(access), _) => line += &format!(" · approved with {}", said(access)),
                (None, None, Some(access)) => line += &format!(" · requests {}", said(access)),
                (None, None, None) => {}
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}
