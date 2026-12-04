//! A project's setup command, run as T3 Code runs a project's setup script: in the worktree just made for a thread,
//! with the project's folder and the worktree's in its environment, before the agent is given a message where the
//! action says the agent waits, and beside the agent otherwise. T3 Code types it into a terminal; the daemon runs it in
//! the user's login shell and shows what it prints in the conversation.

use crate::git::Git;
use crate::store::Store;
use crate::terminal::login_shell;
use crate::thread::Thread;
use lithium_protocol::{Attachment, ItemId, ProjectAction, RuntimeMode, Selection};
use std::ffi::OsString;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::pin::pin;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::oneshot;
use tokio::time::Instant;

/// T3 Code's `T3CODE_PROJECT_ROOT` and `T3CODE_WORKTREE_PATH`, under Lithium's name.
const PROJECT_ROOT: &str = "LITHIUM_PROJECT_ROOT";
const WORKTREE_PATH: &str = "LITHIUM_WORKTREE_PATH";

/// What it prints is shown as text, not drawn in a terminal, as T3 Code asks of its setup terminal.
const PLAIN: [(&str, &str); 2] = [("NO_COLOR", "1"), ("FORCE_COLOR", "0")];

/// As many as T3 Code's setup card shows, each cut to its length.
const PRINTED_LINES: usize = 4;
const PRINTED_LINE: usize = 400;

/// The end of what it printed, where a command fails, is kept past this.
const KEPT: usize = 1 << 20;

/// So that a command printing without pause does not send its clients a change for every write.
const PRINTED_EVERY: Duration = Duration::from_millis(200);

const NAMED: &str = "a project's setup command";

/// Who asked for a thread, which decides by T3 Code's rule whether the project's setup command runs in the worktree
/// made for it: an agent's asking runs it only where that agent works in full access and does not plan, since below
/// that its own commands wait for the user.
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
    let Some((item, stop)) = thread.begin_setup(&action.name, command, action.agent_waits) else { return };
    let running = Running { git, store, thread, item, command: action.command.clone(), root };
    tokio::spawn(running.run(stop));
}

struct Running {
    git: Git,
    store: Store,
    thread: Arc<Thread>,
    item: ItemId,
    command: String,
    root: String,
}

enum Asked {
    Not,
    Stopped,
    Gone,
}

impl Running {
    async fn run(self, stop: oneshot::Receiver<()>) {
        let folder = self.thread.folder();
        let mut asked = Asked::Not;
        let ran = self.ran(&folder, stop, &mut asked).await;
        if let Asked::Gone = asked {
            return;
        }
        let (printed, failed) = match ran {
            Ok((status, printed)) => (printed, failure(status, &asked)),
            Err(error) => (Printed::default(), Some(format!("could not be started: {error}"))),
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
        let stopped = matches!(asked, Asked::Stopped);
        self.thread.end_setup(self.item, attachments, failed.as_deref(), stopped);
    }

    /// Returns once the command has exited, or been ended as the user asked or as its thread went, with what it
    /// printed until then.
    async fn ran(
        &self,
        folder: &str,
        stop: oneshot::Receiver<()>,
        asked: &mut Asked,
    ) -> io::Result<(ExitStatus, Printed)> {
        let (writer, mut reader) = tokio::net::unix::pipe::pipe()?;
        let writer = writer.into_blocking_fd()?;
        let shell = login_shell();
        let mut command = self.git.own_program(&shell);
        // A name that begins with a dash makes a login shell, by convention, which reads the user's own start-up files.
        let mut login = OsString::from("-");
        login.push(shell.file_name().unwrap_or("sh".as_ref()));
        command.arg0(login).arg("-c").arg(&self.command).current_dir(folder);
        command.env(PROJECT_ROOT, &self.root).env(WORKTREE_PATH, folder).envs(PLAIN);
        command.stdin(Stdio::null()).stdout(Stdio::from(writer.try_clone()?)).stderr(Stdio::from(writer));
        let started = self.git.start_own(NAMED, &mut command);
        // Its copies of the pipe's end close here, so that the pipe ends once the command's processes have.
        drop(command);
        let started = started?;
        let asking = async {
            *asked = match stop.await {
                Ok(()) => Asked::Stopped,
                Err(_) => Asked::Gone,
            };
        };
        let mut ending = pin!(started.end_when(asking));
        let (mut printed, mut chunk) = (Printed::default(), vec![0_u8; 64 * 1024]);
        let (mut reading, mut said_at) = (true, Instant::now());
        let status = loop {
            let due = said_at + PRINTED_EVERY;
            tokio::select! {
                status = &mut ending => break status?,
                read = reader.read(&mut chunk), if reading => match read {
                    Ok(0) | Err(_) => reading = false,
                    Ok(read) => printed.take(&chunk[..read]),
                },
                () = tokio::time::sleep_until(due), if printed.unsaid => {
                    self.thread.setup_printed(printed.lines());
                    printed.unsaid = false;
                    said_at = Instant::now();
                }
            }
        };
        // What it wrote before exiting, without waiting for a process it left behind to close the pipe.
        while let Ok(read) = reader.try_read(&mut chunk) {
            if read == 0 {
                break;
            }
            printed.take(&chunk[..read]);
        }
        Ok((status, printed))
    }
}

fn failure(status: ExitStatus, asked: &Asked) -> Option<String> {
    if let Asked::Stopped = asked {
        return Some("was stopped".to_owned());
    }
    match (status.code(), status.signal()) {
        (Some(0), _) => None,
        (Some(code), _) => Some(format!("exited with {code}")),
        (None, Some(signal)) => Some(format!("was ended by signal {signal}")),
        (None, None) => Some("ended without an exit status".to_owned()),
    }
}

fn said(text: String) -> Attachment {
    Attachment::Inline { media_type: "text/plain".to_owned(), text }
}

/// The last [`KEPT`] bytes of what the command printed, and how much came before them.
#[derive(Default)]
struct Printed {
    kept: Vec<u8>,
    dropped: usize,
    unsaid: bool,
}

impl Printed {
    fn take(&mut self, bytes: &[u8]) {
        self.kept.extend_from_slice(bytes);
        if self.kept.len() > KEPT {
            let over = self.kept.len() - KEPT;
            self.kept.drain(..over);
            self.dropped += over;
        }
        self.unsaid = true;
    }

    /// A carriage return redraws a line in place, as a progress bar does, so it ends a line as a newline does.
    fn lines(&self) -> Vec<String> {
        let text = String::from_utf8_lossy(&self.kept);
        let lines = text.split(['\n', '\r']).map(str::trim_end).filter(|line| !line.is_empty());
        let mut last: Vec<String> = lines.rev().take(PRINTED_LINES).map(|line| cut(line, PRINTED_LINE)).collect();
        last.reverse();
        last
    }

    fn whole(self) -> Vec<u8> {
        match self.dropped {
            0 => self.kept,
            dropped => {
                let mut whole = format!("[{dropped} bytes printed before this were not kept]\n").into_bytes();
                whole.extend(self.kept);
                whole
            }
        }
    }
}

fn cut(line: &str, most: usize) -> String {
    match line.char_indices().nth(most) {
        Some((at, _)) => line[..at].to_owned(),
        None => line.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use crate::daemon::{Agents, Daemon};
    use crate::git::Git;
    use crate::git::tests::git;
    use crate::store::Store;
    use crate::store::tests::TestDirectory;
    use crate::terminal::Terminals;
    use crate::test_agent::TestAgent;
    use crate::thread::{Sent, Thread};
    use lithium_protocol::{ItemKind, ItemState, NewWorktree, ProjectAction, SendId};
    use std::time::{Duration, Instant};

    fn until(what: &str, thread: &Thread, holds: impl Fn(&[ItemKind]) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let kinds = || {
            let done = |item: &&lithium_protocol::Item| item.state != ItemState::Open;
            thread.read(|thread| thread.items.iter().filter(done).map(|item| item.kind).collect::<Vec<_>>()).unwrap()
        };
        while !holds(&kinds()) {
            assert!(Instant::now() < deadline, "{what} never came: {:?}", kinds());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_failed_setup_the_agent_waits_for_keeps_the_next_message_from_it_even_one_sent_after_it_failed() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _entered = runtime.enter();
        let directory = TestDirectory::new();
        let repository = directory.beside("repository");
        std::fs::create_dir_all(&repository).unwrap();
        let repository = std::fs::canonicalize(repository).unwrap();
        git(&repository, &["init", "--quiet"]);
        let identity = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
        git(&repository, &[&identity[..], &["commit", "--quiet", "--allow-empty", "-m", "First"]].concat());
        let agents = Agents::new().register("test", |_, _| Box::new(TestAgent::new(Duration::ZERO)));
        let (git, terminals) = (Git::with_settings("/dev/null"), Terminals::with_shell(["/bin/false"]));
        let daemon = Daemon::open(Store::open(&directory.0).unwrap(), agents, git, terminals).unwrap();
        let folder = repository.to_str().unwrap();
        let start = |worktree| runtime.block_on(daemon.start(SendId::new().unwrap(), None, folder, worktree, None));
        let project = start(None).unwrap().project();
        let action = ProjectAction {
            id: "setup".to_owned(),
            name: "Setup".to_owned(),
            command: "exit 3".to_owned(),
            run_on_worktree_create: true,
            agent_waits: true,
        };
        runtime.block_on(daemon.set_project_actions(project, vec![action])).unwrap();

        let thread = start(Some(&NewWorktree::default())).unwrap();
        until("the setup's end", &thread, |done| done.contains(&ItemKind::Setup));
        thread.send(Sent::typed("Build it")).unwrap();
        until("the first turn's end", &thread, |done| done.contains(&ItemKind::Failure));
        let refused = thread.read(|thread| thread.items.iter().any(|item| item.kind == ItemKind::AssistantText));
        thread.send(Sent::typed("Build it")).unwrap();

        assert_eq!(refused, Some(false), "the agent was given the message the setup kept from it");
        until("the agent's reply", &thread, |done| done.contains(&ItemKind::AssistantText));
    }
}
