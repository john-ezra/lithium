//! The commands this machine runs for workflows' runs on other machines. Each is known by the name its run gave it, so
//! that a run that asks again, once its link is back or its own daemon has restarted, waits for the same command and
//! starts no second. None is kept on disk: a command this daemon's stopping cut off is unknown once the daemon is back,
//! and its run then starts it again, as it does one cut off on its own machine.

use crate::child::watched::{Stopping, failure, watched};
use crate::daemon::Daemon;
use crate::setup::shell_command;
use lithium_protocol::{CommandEnd, SendId, request};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// How long the end of a command is kept for a run that has not asked to forget it. A run away for longer finds the
/// command unknown and starts it again.
const KEPT_FOR: Duration = Duration::from_secs(24 * 60 * 60);

const NAMED: &str = "a workflow's command for another machine";

const NO_PROJECT: &str = "This machine has no project in that folder.";

/// How a command ended, or why it could not be started, and when.
type Ended = Option<(Result<CommandEnd, String>, Instant)>;

#[derive(Default)]
pub(crate) struct Hosted(Mutex<HashMap<SendId, Command>>);

struct Command {
    /// None while it runs.
    ended: watch::Receiver<Ended>,
    stop: watch::Sender<bool>,
}

impl Hosted {
    fn lock(&self) -> MutexGuard<'_, HashMap<SendId, Command>> {
        self.0.lock().expect("a command is only added and removed")
    }

    /// Returns once the command has ended, with how, or why it could not be started. Never returns where this
    /// daemon's stopping cut the command off: the run hears of that only as its link drops.
    pub(crate) async fn run(daemon: &Arc<Daemon>, asked: request::RunCommand) -> Result<CommandEnd, String> {
        let mut ended = {
            let mut commands = daemon.workflows().hosted().lock();
            commands.retain(|_, command| match &*command.ended.borrow() {
                Some((_, at)) => at.elapsed() < KEPT_FOR,
                None => true,
            });
            match commands.get(&asked.name) {
                Some(command) => command.ended.clone(),
                None => {
                    if !daemon.projects().knows_folder(Path::new(&asked.folder)) {
                        return Err(NO_PROJECT.to_owned());
                    }
                    let (tell, ended) = watch::channel(None);
                    let (stop, stopping) = Stopping::new();
                    commands.insert(asked.name, Command { ended: ended.clone(), stop });
                    tokio::spawn(running(daemon.clone(), asked, stopping, tell));
                    ended
                }
            }
        };
        let ended = ended.wait_for(Option::is_some).await.ok().and_then(|ended| ended.clone());
        match ended {
            Some((ended, _)) => ended,
            None => std::future::pending().await,
        }
    }

    /// Ends the command where it still runs, and forgets it.
    pub(crate) fn end(&self, name: SendId) {
        if let Some(command) = self.lock().remove(&name) {
            command.stop.send_replace(true);
        }
    }

    /// As a workflow's `read` on its own machine, of a file within a project's folder here.
    pub(crate) async fn read(daemon: &Daemon, asked: request::ReadWithin) -> Result<Option<String>, String> {
        if !daemon.projects().knows_folder(Path::new(&asked.folder)) {
            return Err(NO_PROJECT.to_owned());
        }
        crate::viewer::read_within(asked.folder, asked.path, daemon.store().home().userdata()).await
    }
}

/// Says nothing of a command this daemon's stopping ended, so that whoever waits for it is left waiting.
async fn running(daemon: Arc<Daemon>, asked: request::RunCommand, stopping: Stopping, tell: watch::Sender<Ended>) {
    let git = daemon.git();
    let shell = shell_command(git, &asked.command, &asked.folder);
    let ran = watched(shell, |command| git.start_own(None, NAMED, command), stopping.asked(), |_| {}).await;
    if git.stopping() {
        return;
    }
    let ended = match ran {
        Ok((status, printed)) => Ok(CommandEnd {
            code: status.code(),
            failed: failure(status),
            printed: String::from_utf8_lossy(&printed.whole()).into_owned(),
        }),
        Err(error) => Err(format!("The command could not be started: {error}")),
    };
    tell.send_replace(Some((ended, Instant::now())));
}
