//! A machine without either app can still review invitations over SSH. Only the
//! running local daemon owns the pending requests, codes and group identity.
use crate::local_daemon::LocalDaemon;
use lithium_protocol::machines::{
    HubAction, MachineKind, MachinesAnswer, MachinesRequest, PairingRequest, ReachableBy,
};
use std::ffi::OsString;
use std::process::ExitCode;

const HELP: &str = "\
Usage: lithiumd pair <action>

  --requests                     List incoming Tailscale requests
  --approve <id> [--as <kind>]   Approve one request, then retry from that device
  --allow <name> [--as <kind>]   Create a one-use link valid for five minutes
  --revoke <number>              Revoke an unused link
  --reachable-by code|tailscale  Require a link or also accept pairing requests
  --lan on|off                   Listen on a trusted local network
  --hub                          Show the current hub
  --review-group                 Approve roles after an upgrade or a permissions conflict
  --move-hub <name>              Transfer this hub to another full member
  --forget <name>                Remove a machine from the group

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
    let (args, kind) = match args {
        ["--approve" | "--allow", _, "--as", kind] => (&args[..2], kind.parse()?),
        _ => (args, MachineKind::Worker),
    };
    let request = match args {
        ["--hub"] => MachinesRequest::Hub { action: HubAction::Status },
        ["--review-group"] => return super::review_group::review(&mut daemon).await,
        ["--move-hub", name] => MachinesRequest::Hub { action: HubAction::Move { name: (*name).into() } },
        ["--requests"] => MachinesRequest::List,
        ["--forget", name] => MachinesRequest::Forget { name: (*name).into() },
        ["--approve", id] => {
            MachinesRequest::Approve { id: id.parse().map_err(|_| "Expected a request number.")?, kind }
        }
        ["--allow", name] => MachinesRequest::Allow { name: (*name).into(), kind },
        ["--revoke", id] => MachinesRequest::Revoke { code: id.parse().map_err(|_| "Expected a code number.")? },
        ["--lan", enabled @ ("on" | "off")] => MachinesRequest::SetLan { enabled: *enabled == "on" },
        ["--reachable-by", "tailscale"] => MachinesRequest::SetReachability { by: ReachableBy::Tailscale },
        ["--reachable-by", "code"] => MachinesRequest::SetReachability { by: ReachableBy::Code },
        _ => return Err("Unexpected arguments. Run lithiumd pair --help.".into()),
    };
    match daemon.ask(request).await? {
        MachinesAnswer::Refused { reason } => Err(reason),
        MachinesAnswer::Hub { summary } => Ok(summary),
        MachinesAnswer::Machines { pairing_requests, .. } => Ok(requests(pairing_requests)),
        MachinesAnswer::Done if args[0] == "--forget" => {
            let mut notice = "Removed the machine from the group.".to_owned();
            if let Ok(MachinesAnswer::Hub { summary }) =
                daemon.ask(MachinesRequest::Hub { action: HubAction::Status }).await
            {
                notice.push('\n');
                notice.push_str(&summary);
            }
            Ok(notice)
        }
        MachinesAnswer::Done if args[0] == "--revoke" => Ok("Link revoked.".into()),
        MachinesAnswer::Done => Ok(format!("Approved as {kind:?}. Retry from that device before the request expires.")),
        MachinesAnswer::Code { id, code, listening, .. } => {
            if listening.is_empty() {
                return Err("No listening address. Run lithiumd pair --reachable-by tailscale or lithiumd pair --lan on, then create a new link.".into());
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

fn requests(requests: Vec<PairingRequest>) -> String {
    if requests.is_empty() {
        return "No pending Tailscale requests.".into();
    }
    requests
        .into_iter()
        .map(|request| {
            let name = request.name.replace(char::is_control, " ");
            let mut line = format!("{}  {name}", request.id);
            if let Some(kind) = request.joining_as {
                line += &format!(" wants this machine to join its group as {kind:?}");
            }
            if let Some(kind) = request.approved {
                line += &format!(" · approved as {kind:?}");
            } else if let Some(kind) = request.requested {
                line += &format!(" · requests {kind:?}");
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}
