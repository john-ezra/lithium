//! What a run has another machine of its group do: run a command, and read a file. Both work in that machine's project
//! of the repository the run's own folder has, in the project's folder as it stands. Lithium carries what is asked and
//! what comes of it over its link, and moves no file of the project.

use crate::daemon::Daemon;
use crate::delegation::remote::{self, Counterpart, FIRST_RETRY, LONGEST_RETRY, ReachFailure, RemoteDaemon};
use lithium_protocol::{CommandEnd, SendId, WORKFLOW_CALLS, request};
use std::io;
use std::sync::Arc;

/// Why nothing came of what was asked: the link dropped, which trying again may mend, or the words to tell the script.
enum Failed {
    Dropped,
    Refused(String),
}

impl From<io::Error> for Failed {
    fn from(_: io::Error) -> Self {
        Self::Dropped
    }
}

/// Runs `command` on `machine` and returns once it has ended there, however often the link drops meanwhile: the
/// command goes on without it, and asked for again by its `name` it is waited for and not run a second time. The error
/// is why it did not run, in words for the script. A machine that cannot be reached is one only before the command was
/// first asked of it.
pub(super) async fn run(
    daemon: &Arc<Daemon>,
    folder: &str,
    machine: &str,
    name: SendId,
    command: &str,
) -> Result<CommandEnd, String> {
    let (mut wait, mut asked) = (FIRST_RETRY, false);
    loop {
        match remote::reach(&daemon.machines, machine).await {
            Ok(mut far) => {
                wait = FIRST_RETRY;
                let ran = async {
                    let folder = project_folder(daemon, folder, machine, &mut far).await?;
                    asked = true;
                    let asking = request::RunCommand { name, folder, command: command.to_owned() };
                    far.ask(asking).await?.map_err(|failure| Failed::Refused(failure.message))
                };
                let ran = ran.await;
                match ran {
                    Ok(ended) => return Ok(ended),
                    Err(Failed::Refused(why)) => return Err(why),
                    Err(Failed::Dropped) if !asked => return Err(dropped(machine)),
                    Err(Failed::Dropped) => {}
                }
            }
            Err(ReachFailure { reason, lasting }) if lasting || !asked => return Err(reason),
            Err(_) => {}
        }
        if tokio::time::timeout(wait, daemon.machines.reconnected(machine)).await.is_ok() {
            wait = FIRST_RETRY;
        } else {
            wait = (wait * 2).min(LONGEST_RETRY);
        }
    }
}

/// Ends the command of that name on `machine` where it still runs, and has the machine forget it. Not waited for: a
/// machine out of reach keeps the command, and forgets it in its own time.
pub(super) fn end(daemon: &Arc<Daemon>, machine: String, name: SendId) {
    let daemon = daemon.clone();
    tokio::spawn(async move {
        if let Ok(mut far) = remote::reach(&daemon.machines, &machine).await {
            let _ = far.ask(request::EndCommand { name }).await;
        }
    });
}

/// As a workflow's `read` on its own machine, of a file of the project on `machine`.
pub(super) async fn read(daemon: &Daemon, folder: &str, machine: &str, path: &str) -> Result<Option<String>, String> {
    let mut far = remote::reach(&daemon.machines, machine).await.map_err(|unreached| unreached.reason)?;
    let read = async {
        let folder = project_folder(daemon, folder, machine, &mut far).await?;
        let asking = request::ReadWithin { folder, path: path.to_owned() };
        far.ask(asking).await?.map_err(|failure| Failed::Refused(failure.message))
    };
    read.await.map_err(|failed| match failed {
        Failed::Dropped => dropped(machine),
        Failed::Refused(why) => why,
    })
}

fn dropped(machine: &str) -> String {
    format!("The link to {machine} dropped.")
}

/// Where on `machine` a run in `folder` works.
async fn project_folder(
    daemon: &Daemon,
    folder: &str,
    machine: &str,
    far: &mut RemoteDaemon,
) -> Result<String, Failed> {
    if !far.offers(WORKFLOW_CALLS) {
        return Err(Failed::Refused(format!(
            "The Lithium on {machine} is older than this one, and runs no command and reads no file for a workflow. \
             Update it."
        )));
    }
    let projects = far.workspace().await?.projects;
    let why = match remote::counterpart(daemon, folder, far, &projects).await? {
        Counterpart::One(folder) => return Ok(folder),
        Counterpart::NoRepository => format!(
            "This run's folder has no Git repository, which is what Lithium finds the same project on {machine} by."
        ),
        Counterpart::None => format!(
            "{machine} has no project of this repository. Add the project to {machine} first. Its projects: {}.",
            remote::named(&projects)
        ),
        Counterpart::Several(several) => format!(
            "Several projects on {machine} have this repository: {}. A workflow works in the one project a machine has \
             of it.",
            remote::named(&several)
        ),
    };
    Err(Failed::Refused(why))
}
