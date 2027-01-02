//! A project's setup command, run in the worktree just made for a thread, with the project's folder and the worktree's
//! in its environment, before the agent is given a message where the action says the agent waits, and beside the agent
//! otherwise. The daemon runs it in the user's login shell and shows what it prints in the conversation.

use crate::child::watched::{OutputTail, failure, watched};
use crate::git::Git;
use crate::store::Store;
use crate::terminal::{login_shell, runs};
use crate::thread::Thread;
use lithium_protocol::{Attachment, ItemId, ProjectAction, RuntimeMode, Selection};
use std::io;
use std::process::ExitStatus;
use std::sync::Arc;
use tokio::process::Command;
use tokio::sync::oneshot;

const PROJECT_ROOT: &str = "LITHIUM_PROJECT_ROOT";
const WORKTREE_PATH: &str = "LITHIUM_WORKTREE_PATH";

/// What it prints is shown as text, not drawn in a terminal.
const PLAIN: [(&str, &str); 2] = [("NO_COLOR", "1"), ("FORCE_COLOR", "0")];

pub(crate) const NAMED: &str = "a project's setup command";

/// Who asked for a thread, which decides whether the project's setup command runs in the worktree made for it: an
/// agent's asking runs it only where that agent works in full access and does not plan, since below that its own
/// commands wait for the user.
#[derive(Clone, Copy, Debug)]
pub(crate) enum AskedBy {
    User,
    Agent { mode: RuntimeMode, plan: bool },
}

impl AskedBy {
    pub(crate) fn agent(selection: &Selection) -> Self {
        Self::Agent { mode: selection.mode, plan: selection.plan }
    }

    pub(crate) fn runs_setup(self) -> bool {
        match self {
            Self::User => true,
            Self::Agent { mode, plan } => mode == RuntimeMode::FullAccess && !plan,
        }
    }
}

/// Opens the thread's setup item at once, so that a thread held for it waits for its end, and runs the command beside
/// the caller.
pub(crate) fn run(git: Git, store: Store, thread: Arc<Thread>, action: &ProjectAction, root: String) {
    let command = Attachment::Inline { media_type: "text/plain".to_owned(), text: action.command.clone() };
    let Some((item, stop)) = thread.setup().begin(&action.name, command, action.agent_waits) else { return };
    let running = SetupRun { git, store, thread, item, command: action.command.clone(), root };
    tokio::spawn(running.run(stop));
}

struct SetupRun {
    git: Git,
    store: Store,
    thread: Arc<Thread>,
    item: ItemId,
    command: String,
    root: String,
}

enum StopRequest {
    Not,
    Stopped,
    Gone,
}

impl SetupRun {
    async fn run(self, stop: oneshot::Receiver<()>) {
        let folder = self.thread.folder();
        let mut asked = StopRequest::Not;
        let ran = self.ran(&folder, stop, &mut asked).await;
        if let StopRequest::Gone = asked {
            return;
        }
        let (printed, failed) = match ran {
            Ok((_, printed)) if matches!(asked, StopRequest::Stopped) => (printed, Some("was stopped".to_owned())),
            Ok((status, printed)) => (printed, failure(status)),
            Err(error) => (OutputTail::default(), Some(format!("could not be started: {error}"))),
        };
        let (last, printed) = (printed.lines(), printed.whole());
        let mut attachments = Vec::new();
        if !printed.is_empty() {
            let (store, thread) = (self.store.clone(), self.thread.id());
            let kept = tokio::task::spawn_blocking(move || store.keep(thread, "text/plain", printed)).await;
            match kept.map_err(io::Error::other).flatten() {
                Ok(output) => attachments.push(output),
                Err(error) => attachments.push(said(format!("The daemon could not keep what it printed: {error}"))),
            }
        }
        if let Some(why) = &failed {
            // What is kept apart is read only when the item opens, so its last lines go with why it failed.
            let apart = matches!(attachments.first(), Some(Attachment::Stored { .. }));
            let last = if apart { last.into_iter().map(|line| line + "\n").collect() } else { String::new() };
            attachments.push(said(format!("{last}The setup command {why}.")));
        }
        let stopped = matches!(asked, StopRequest::Stopped);
        self.thread.setup().end(self.item, attachments, failed.as_deref(), stopped);
    }

    /// Returns once the command has exited, or been ended as the user asked or as its thread went, with what it
    /// printed until then.
    async fn ran(
        &self,
        folder: &str,
        stop: oneshot::Receiver<()>,
        asked: &mut StopRequest,
    ) -> io::Result<(ExitStatus, OutputTail)> {
        let asking = async {
            *asked = match stop.await {
                Ok(()) => StopRequest::Stopped,
                Err(_) => StopRequest::Gone,
            };
        };
        let start = |command: &mut Command| self.git.start_own(Some(self.thread.id()), NAMED, command);
        let printed = |lines| self.thread.setup().printed(lines);
        watched(command(&self.git, &self.command, &self.root, folder), start, asking, printed).await
    }
}

/// The project's setup command, to run in `folder`, which is the project's own folder `root` or a worktree of it.
pub(crate) fn command(git: &Git, line: &str, root: &str, folder: &str) -> Command {
    let mut command = shell_command(git, line, folder);
    command.env(PROJECT_ROOT, root).env(WORKTREE_PATH, folder);
    command
}

/// A command line the daemon runs itself, in the user's login shell, to show what it prints.
pub(crate) fn shell_command(git: &Git, line: &str, folder: &str) -> Command {
    let shell = login_shell();
    let mut command = git.own_program(&shell);
    runs(&mut command, &shell, line).current_dir(folder).envs(PLAIN);
    command
}

/// A program the daemon runs itself with the arguments as they are, found and run as [`shell_command`] runs one.
#[cfg(unix)]
pub(crate) fn program_command(git: &Git, program: &[String], folder: &str) -> Command {
    let shell = login_shell();
    let mut command = git.own_program(&shell);
    crate::terminal::runs_program(&mut command, &shell, program).current_dir(folder).envs(PLAIN);
    command
}

/// PowerShell and cmd pass no argument on as it is, so the daemon starts the program without one.
#[cfg(windows)]
pub(crate) fn program_command(git: &Git, program: &[String], folder: &str) -> Command {
    let (name, arguments) = program.split_first().map_or(("", program), |(name, rest)| (name.as_str(), rest));
    let mut command = git.own_program(lithium_protocol::program_named(name, None));
    command.args(arguments).current_dir(folder).envs(PLAIN);
    command
}

fn said(text: String) -> Attachment {
    Attachment::Inline { media_type: "text/plain".to_owned(), text }
}

#[cfg(test)]
mod tests {
    use crate::agents::Agents;
    use crate::daemon::Daemon;
    use crate::delegation::{self, DelegationRequest};
    use crate::git::Git;
    use crate::git::tests::git;
    use crate::store::Store;
    use crate::store::tests::TestDirectory;
    use crate::terminal::Terminals;
    use crate::test_agent::TestAgent;
    use crate::thread::{SentMessage, Thread};
    use lithium_protocol::{ItemKind, ItemState, NewWorktree, ProjectAction, SendId, TaskStatus};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use tokio::runtime::Runtime;

    /// A daemon whose project in a repository of its own has `command` as a setup the agent waits for.
    fn setting_up(runtime: &Runtime, directory: &TestDirectory, command: &str) -> (Arc<Daemon>, String) {
        let repository = directory.beside("repository");
        std::fs::create_dir_all(&repository).unwrap();
        let repository = lithium_protocol::canonical(repository).unwrap();
        git(&repository, &["init", "--quiet"]);
        let identity = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
        git(&repository, &[&identity[..], &["commit", "--quiet", "--allow-empty", "-m", "First"]].concat());
        let agents = Agents::new().register("test", |_, _| Box::new(TestAgent::new(Duration::ZERO)));
        let (git, terminals) = (Git::with_settings("/dev/null"), Terminals::with_shell(["/bin/false"]));
        let daemon = Arc::new(Daemon::open(Store::open(&directory.0).unwrap(), agents, git, terminals).unwrap());
        let folder = repository.into_os_string().into_string().unwrap();
        let first = runtime.block_on(daemon.start(SendId::new().unwrap(), None, &folder, None, None)).unwrap();
        let action = ProjectAction {
            id: "setup".to_owned(),
            name: "Setup".to_owned(),
            command: command.to_owned(),
            run_on_worktree_create: true,
            agent_waits: true,
        };
        runtime
            .block_on(
                daemon
                    .projects()
                    .edit_local(first.project(), lithium_protocol::request::ProjectChange::Actions(vec![action])),
            )
            .unwrap();
        (daemon, folder)
    }

    fn until(what: &str, holds: impl Fn() -> bool) {
        // Windows runs PowerShell for a setup command, which can exceed ten seconds under parallel unit tests.
        let deadline = Instant::now() + Duration::from_secs(60);
        while !holds() {
            assert!(Instant::now() < deadline, "{what} never came");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn ended(thread: &Thread, kind: ItemKind) -> bool {
        thread.read(|thread| thread.items.iter().any(|item| item.kind == kind && item.state != ItemState::Open))
            == Some(true)
    }

    #[test]
    fn a_failed_setup_the_agent_waits_for_keeps_the_next_message_from_it_even_one_sent_after_it_failed() {
        let runtime = Runtime::new().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let (daemon, folder) = setting_up(&runtime, &directory, "exit 3");

        let worktree = NewWorktree::default();
        let thread = runtime.block_on(daemon.start(SendId::new().unwrap(), None, &folder, Some(&worktree), None));
        let thread = thread.unwrap();
        until("the setup's end", || ended(&thread, ItemKind::Setup));
        thread.send(SentMessage::typed("Build it")).unwrap();
        until("the first turn's end", || ended(&thread, ItemKind::Failure));
        let refused = thread.read(|thread| thread.items.iter().any(|item| item.kind == ItemKind::AssistantText));
        thread.send(SentMessage::typed("Build it")).unwrap();

        assert_eq!(refused, Some(false), "the agent was given the message the setup kept from it");
        until("the agent's reply", || ended(&thread, ItemKind::AssistantText));
    }

    #[test]
    fn a_delegated_task_stopped_as_the_setup_it_waits_for_runs_ends_interrupted() {
        let runtime = Runtime::new().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let (daemon, folder) = setting_up(&runtime, &directory, "sleep 30");
        let parent = runtime.block_on(daemon.start(SendId::new().unwrap(), None, &folder, None, None)).unwrap();
        let asked = DelegationRequest {
            task: "Check the dates".to_owned(),
            title: None,
            worktree: true,
            role: None,
            agent: delegation::TaskAgent::Parents,
            model: Default::default(),
            mode: None,
            plan: None,
            request: None,
            values: None,
        };
        let Ok(task) = runtime.block_on(delegation::delegate(&daemon, parent.id(), asked)) else {
            panic!("the task was not delegated")
        };
        let child = daemon.thread(task.child).unwrap();
        let setting_up = || child.read(|thread| thread.items.iter().any(|item| item.kind == ItemKind::Setup));
        until("the setup", || setting_up() == Some(true));

        delegation::stop(&daemon, &child);
        until("the task's end", || parent.tasks().get(task.id).is_some_and(|task| task.ended.is_some()));

        let status = parent.tasks().get(task.id).and_then(|task| task.ended).map(|ended| ended.status);
        assert_eq!(status, Some(TaskStatus::Interrupted), "the parent was told the stopped task was done");
    }
}
