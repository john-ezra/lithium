//! One review on the existing hub, including a hub managed over SSH. No role is preselected.

use crate::local_daemon::LocalDaemon;
use lithium_protocol::machines::{HubAction, MachineKind, MachinesAnswer, MachinesRequest};
use std::collections::BTreeMap;
use std::io::{self, Write};

pub(super) async fn review(daemon: &mut LocalDaemon) -> Result<String, String> {
    let (group, members) = match daemon.ask(MachinesRequest::List).await? {
        MachinesAnswer::Machines { trust, review_members, .. } => {
            let group = trust.review.ok_or("This group does not need a permissions review.")?;
            if review_members.is_empty() {
                return Err(trust.notices().join("\n"));
            }
            if trust.conflict {
                println!("Signed permissions conflict. Check every member before granting access again.");
            }
            (group, review_members)
        }
        MachinesAnswer::Refused { reason } | MachinesAnswer::Unreachable { reason } => return Err(reason),
        _ => return Err("The daemon did not return the group.".into()),
    };
    println!("Choose a role for each machine. Pairings will stay in place.");
    println!("Workers receive delegated tasks. Controllers send work. Choose both to send and receive.");
    println!("Controller and Both grant access to the group's files, terminals and shared Linear key.");
    let mut ordered: Vec<_> = members.into_iter().collect();
    ordered.sort_by(|a, b| a.1.cmp(&b.1));
    let mut roles = BTreeMap::new();
    let mut summary = Vec::new();
    for (id, name) in ordered {
        let choices = if name.is_none() { "controller or both" } else { "worker, controller or both" };
        let label = name.as_deref().unwrap_or("This machine (hub)");
        let label = format!("{label} · {:.8}", id.0);
        let word = read(&format!("{label} ({choices})"))?;
        let kind: MachineKind = word.parse().map_err(|_| format!("Choose {choices}. Nothing changed."))?;
        if name.is_none() && kind == MachineKind::Worker {
            return Err("The hub must be a controller or both. Nothing changed.".into());
        }
        roles.insert(id, kind);
        summary.push(format!("{label} · {word}"));
    }
    println!("\n{}", summary.join("\n"));
    if read("Type approve to save all permissions")? != "approve" {
        return Err("Review cancelled. Nothing changed.".into());
    }
    let action = HubAction::Review { group, roles };
    match daemon.ask(MachinesRequest::Hub { action }).await? {
        MachinesAnswer::Hub { summary } => {
            let status = match daemon.ask(MachinesRequest::Hub { action: HubAction::Status }).await {
                Ok(MachinesAnswer::Hub { summary }) => summary,
                _ => "Check lithiumd pair --hub for pending permissions.".into(),
            };
            Ok(format!("{summary}\n{status}"))
        }
        MachinesAnswer::Refused { reason } | MachinesAnswer::Unreachable { reason } => Err(reason),
        _ => Err("The hub did not confirm the review. Check lithiumd pair --hub.".into()),
    }
}

fn read(prompt: &str) -> Result<String, String> {
    print!("{prompt}  ");
    io::stdout().flush().map_err(|error| error.to_string())?;
    let mut line = String::new();
    io::stdin().read_line(&mut line).map_err(|error| error.to_string())?;
    if line.trim().is_empty() {
        return Err("Review cancelled. Nothing changed.".into());
    }
    Ok(line.trim().to_ascii_lowercase())
}
