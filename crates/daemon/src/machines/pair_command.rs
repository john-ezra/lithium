//! A machine without either app can manage its group over SSH. The running
//! local daemon owns the pending requests, codes and group identity.
use crate::local_daemon::LocalDaemon;
use lithium_protocol::machines::{
    HubAction, MachineKind, MachinesAnswer, MachinesRequest, PHONES, PairedPhone, PairingRequest, ReachableBy,
};
use std::ffi::OsString;
use std::io::IsTerminal;
use std::process::ExitCode;

const HELP: &str = "\
Usage: lithiumd pair <action>

  --requests                     List incoming Tailscale requests
  --approve <id> [--as <kind>]   Approve a pending request and its role
  --allow <name> [--as <kind>]   Create a one-use link valid for five minutes
  --revoke <number>              Revoke an unused link
  --reachable-by code|tailscale  Require a link or also accept pairing requests
  --lan on|off                   Listen on a trusted local network
  --hub                          Show the current hub and what needs attention
  --kind <kind> [--of <name>]    Set the role here or on another machine
  --move-hub <name>              Transfer this hub to another full member
  --recover-hub --confirm        Replace a lost group from this machine
  --join-replacement <name> <link>
                                 Leave the old group and join its replacement
  --forget <name>                Remove a machine from the group
  --phone [<name>]               Show a phone a one-use link, also as a QR code
  --phones                       List paired phones
  --forget-phone <name>          Remove a phone and end its connection

New members default to worker. Only grant controller or both to machines
you trust with the group's conversations, files and terminals.";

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
    let (args, chosen) = match args {
        ["--approve" | "--allow", _, "--as", kind] => (&args[..2], Some(kind.parse()?)),
        _ => (args, None),
    };
    let mut kind = chosen.unwrap_or(MachineKind::Worker);
    let mut approving = None;
    let request = match args {
        ["--hub"] => MachinesRequest::Hub { action: HubAction::Status },
        ["--kind", kind] => MachinesRequest::SetKind { machine: None, kind: kind.parse()? },
        ["--kind", kind, "--of", name] => {
            MachinesRequest::SetKind { machine: Some((*name).into()), kind: kind.parse()? }
        }
        ["--move-hub", name] => MachinesRequest::Hub { action: HubAction::Move { name: (*name).into() } },
        ["--recover-hub", "--confirm"] => MachinesRequest::Hub { action: HubAction::Recover },
        ["--join-replacement", name, link] => MachinesRequest::Hub { action: HubAction::join_replacement(name, link)? },
        ["--requests"] => MachinesRequest::List,
        ["--forget", name] => MachinesRequest::Forget { name: (*name).into() },
        ["--approve", id] => {
            let request = pending(&mut daemon, id.parse().map_err(|_| "Expected a request number.")?).await?;
            // An invitation into the caller's group offers no role to choose: the caller keeps its own.
            if let (None, Some(_), Some(own)) = (chosen, request.joining_as, request.requested) {
                kind = own;
            }
            let id = request.id;
            approving = Some(request);
            MachinesRequest::Approve { id, kind }
        }
        ["--allow", name] => MachinesRequest::Allow { name: (*name).into(), kind },
        ["--phone"] => MachinesRequest::AllowPhone { machine: None, name: None },
        ["--phone", name] => MachinesRequest::AllowPhone { machine: None, name: Some((*name).into()) },
        ["--phones"] => MachinesRequest::Phones { machine: None, known: None },
        ["--forget-phone", name] => MachinesRequest::ForgetPhone { machine: None, name: (*name).into() },
        ["--revoke", id] => {
            MachinesRequest::Revoke { machine: None, code: id.parse().map_err(|_| "Expected a code number.")? }
        }
        ["--lan", enabled @ ("on" | "off")] => MachinesRequest::SetLan { enabled: *enabled == "on" },
        ["--reachable-by", "tailscale"] => MachinesRequest::SetReachability { by: ReachableBy::Tailscale },
        ["--reachable-by", "code"] => MachinesRequest::SetReachability { by: ReachableBy::Code },
        _ => return Err("Unexpected arguments. Run lithiumd pair --help.".into()),
    };
    if request.concerns_phones() && !hello.supports(PHONES) {
        return Err("Update and restart the local daemon first.".into());
    }
    match daemon.ask(request).await? {
        MachinesAnswer::Refused { reason } | MachinesAnswer::Unreachable { reason } => Err(reason),
        MachinesAnswer::Hub { summary } => Ok(summary),
        MachinesAnswer::Machines { pairing_requests, .. } => Ok(requests(pairing_requests)),
        MachinesAnswer::Kind { machine, kind } => {
            let name = machine.as_deref().unwrap_or("This machine").replace(char::is_control, " ");
            Ok(with_status(&mut daemon, format!("{name} is set to {kind:?}.")).await)
        }
        MachinesAnswer::Done if args[0] == "--forget" => {
            Ok(with_status(&mut daemon, "Removed the machine from the group.".to_owned()).await)
        }
        MachinesAnswer::Done if args[0] == "--revoke" => Ok("Link revoked.".into()),
        MachinesAnswer::Done if args[0] == "--forget-phone" => Ok("Phone removed.".into()),
        MachinesAnswer::Phones { phones, .. } => Ok(phones_listed(&phones)),
        MachinesAnswer::Done if let Some(request) = approving => Ok(request.approved_as(kind)),
        MachinesAnswer::Code { id, code, listening, .. } => {
            if listening.is_empty() {
                return Err("No listening address. Run lithiumd pair --reachable-by tailscale or lithiumd pair --lan on, then create a new link.".into());
            }
            if args[0] == "--phone" {
                let link = code.phone_link(&listening);
                let drawn = std::io::stdout().is_terminal().then(|| lithium_remote::qr::drawn(&link)).flatten();
                let drawn = drawn.map_or(String::new(), |drawn| format!("{drawn}\n"));
                return Ok(format!("One-use link {id} for a phone, valid for five minutes\n\n{drawn}{link}"));
            }
            Ok(format!("One-use link {id} for {kind:?}, valid for five minutes\n{}", code.link(&listening)))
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
            // An invitation names the role offered here. The other role it carries is the caller's own.
            match (request.joining_as, request.approved, request.requested) {
                (Some(role), approved, _) => {
                    line += &format!(" wants this machine to join its group as {role:?}");
                    line += if approved.is_some() { " · approved" } else { "" };
                }
                (None, Some(kind), _) => line += &format!(" · approved as {kind:?}"),
                (None, None, Some(kind)) => line += &format!(" · requests {kind:?}"),
                (None, None, None) => {}
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}
