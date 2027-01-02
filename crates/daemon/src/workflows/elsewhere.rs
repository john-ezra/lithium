//! What a run has another machine of its group do: run a command, read a file, and start an agent, whose answer in a
//! shape it takes. All work in that machine's project of the repository the run's own folder has, in the project's
//! folder as it stands. Lithium carries what is asked and what comes of it over its link, and moves no file of the
//! project.

use super::answers::HandedIn;
use crate::daemon::Daemon;
use crate::delegation::DelegationRequest;
use crate::delegation::remote::{self, Counterpart, FIRST_RETRY, ReachFailure, RemoteDaemon};
use crate::thread::Thread;
use lithium_protocol::{
    CommandEnd, Project, RequestId, SendId, Task, WORKFLOW_ANSWERS, WORKFLOW_CALLS, WORKFLOW_PROGRAMS, WorkflowCommand,
    request,
};
use serde_json::{Map, Value};
use std::io;
use std::sync::Arc;
use tokio::sync::oneshot;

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

impl Failed {
    /// In words for the script, of what is not tried again.
    fn said(self, machine: &str) -> String {
        match self {
            Self::Dropped => format!("The link to {machine} dropped."),
            Self::Refused(why) => why,
        }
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
    command: &WorkflowCommand,
) -> Result<CommandEnd, String> {
    let (mut wait, mut asked) = (FIRST_RETRY, false);
    loop {
        match remote::reach(&daemon.machines, machine).await {
            Ok(mut far) => {
                wait = FIRST_RETRY;
                let ran = async {
                    let folder = project_folder(daemon, folder, machine, &mut far).await?;
                    if matches!(command, WorkflowCommand::Program(_)) && !far.offers(WORKFLOW_PROGRAMS) {
                        return Err(Failed::Refused(format!(
                            "The Lithium on {machine} is older than this one, and runs a command given as text but not \
                             one given as a list. Update it."
                        )));
                    }
                    asked = true;
                    let asking = request::RunCommand { name, folder, command: command.clone() };
                    far.ask(asking).await?.map_err(|failure| Failed::Refused(failure.message))
                };
                let ran = ran.await;
                match ran {
                    Ok(ended) => return Ok(ended),
                    Err(Failed::Dropped) if asked => {}
                    Err(failed) => return Err(failed.said(machine)),
                }
            }
            Err(ReachFailure { reason, lasting }) if lasting || !asked => return Err(reason),
            Err(_) => {}
        }
        remote::before_retry(&daemon.machines, machine, &mut wait).await;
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
    read.await.map_err(|failed| failed.said(machine))
}

/// Starts the task `asked` is on `machine`, for the run in `parent`: an agent's, in the project there that the run's
/// commands work in. The error is why it did not start, in words for the script.
pub(super) async fn agent(
    daemon: &Arc<Daemon>,
    parent: Arc<Thread>,
    machine: &str,
    asked: DelegationRequest,
) -> Result<Task, String> {
    let mut far = remote::reach(&daemon.machines, machine).await.map_err(|unreached| unreached.reason)?;
    let found = project(daemon, &parent.folder(), machine, &mut far).await;
    let project = found.map_err(|failed| failed.said(machine))?.id;
    drop(far);
    let begun = remote::delegate(daemon, parent, machine.to_owned(), Some(project), asked).await;
    begun.map_err(|refusal| refusal.message)
}

/// What an agent on another machine hands in to one message of a run's. It hands in to its own machine's daemon, which
/// is asked for each answer and told how it fared: only the run has the shape to check it against, and the record to
/// keep it in.
pub(super) struct Answers {
    daemon: Arc<Daemon>,
    machine: String,
    message: SendId,
    link: Option<RemoteDaemon>,
    /// The request that waits on the link for the next answer.
    asked: Option<RequestId>,
    /// From the step, how the answer given last fared.
    heard: Option<oneshot::Receiver<Result<(), String>>>,
}

impl Answers {
    /// Those to the message named `message`. `machine` is asked at once where it can be reached, so that it waits from
    /// before the agent has the message, which it may be quick to answer. The error is why that machine carries no
    /// answer, in words for the script.
    pub(super) async fn to(daemon: &Arc<Daemon>, machine: &str, message: SendId) -> Result<Self, String> {
        let (daemon, machine) = (daemon.clone(), machine.to_owned());
        let mut answers = Self { daemon, machine, message, link: None, asked: None, heard: None };
        match answers.ask(None).await {
            Ok(()) | Err(Failed::Dropped) => Ok(answers),
            Err(Failed::Refused(why)) => Err(why),
        }
    }

    /// The next answer the agent hands in, however often the link drops meanwhile. The step says how it fared through
    /// the answer's `told`, and the agent hears as the one after is asked for.
    pub(super) async fn next(&mut self) -> HandedIn {
        // Said once, over the link the answer came by. Where that link has dropped, the machine gives the answer again
        // and the step says the same of it, so that no word on one answer is ever taken for a word on another.
        let mut last = match self.heard.take() {
            Some(heard) => heard.await.ok(),
            None => None,
        };
        let mut wait = FIRST_RETRY;
        loop {
            match self.answered(last.take()).await {
                Ok(answer) => {
                    let (told, heard) = oneshot::channel();
                    self.heard = Some(heard);
                    return HandedIn { answer, told };
                }
                // Nothing more comes from a machine that refuses, and asking it again would only be refused again. The
                // agent's task ends the call.
                Err(Failed::Refused(_)) => return std::future::pending().await,
                Err(Failed::Dropped) => {}
            }
            (self.link, self.asked) = (None, None);
            remote::before_retry(&self.daemon.machines, &self.machine, &mut wait).await;
        }
    }

    /// What the machine answers, asked first where nothing waits there.
    async fn answered(&mut self, last: Option<Result<(), String>>) -> Result<Map<String, Value>, Failed> {
        if self.asked.is_none() {
            self.ask(last).await?;
        }
        let (Some(far), Some(asked)) = (self.link.as_mut(), self.asked) else { return Err(Failed::Dropped) };
        let answer = far.reply(asked).await?.map_err(|refused| Failed::Refused(refused.message))?;
        self.asked = None;
        Ok(answer)
    }

    /// Asks the machine for the next answer, over the link there is or a new one.
    async fn ask(&mut self, last: Option<Result<(), String>>) -> Result<(), Failed> {
        let machine = &self.machine;
        let mut far = match self.link.take() {
            Some(far) => far,
            None => {
                let reached = remote::reach(&self.daemon.machines, machine).await;
                let far = reached.map_err(|unreached| match unreached.lasting {
                    true => Failed::Refused(unreached.reason),
                    false => Failed::Dropped,
                })?;
                if !far.offers(WORKFLOW_ANSWERS) {
                    return Err(Failed::Refused(format!(
                        "The Lithium on {machine} is older than this one, and carries no answer in a shape from an \
                         agent there. Update it, or go by the agent's reply."
                    )));
                }
                far
            }
        };
        self.asked = Some(far.send(request::AwaitAnswer { message: self.message, last }).await?);
        self.link = Some(far);
        Ok(())
    }
}

/// Where on `machine` a command or a file read of a run in `folder` works.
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
    Ok(project(daemon, folder, machine, far).await?.folder)
}

/// The project on `machine` that a run in `folder` works in.
async fn project(daemon: &Daemon, folder: &str, machine: &str, far: &mut RemoteDaemon) -> Result<Project, Failed> {
    let projects = far.workspace().await?.projects;
    let why = match remote::counterpart(daemon, folder, far, &projects).await? {
        Counterpart::One(project) => return Ok(project),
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
