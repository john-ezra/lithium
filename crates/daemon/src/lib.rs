//! Every change to a thread goes through the thread's record, which applies it, appends it to the thread's file in the
//! [`Store`], and hands it to each connected client in the same step, so a daemon that stops comes back with every
//! thread. Agents report their turns through a [`Turn`], so the daemon never asks which agent it holds.

mod account;
mod accounts;
mod agent;
mod agents;
mod antigravity;
mod attachments;
mod browse;
mod checkpoint;
mod child;
mod claude;
mod codex;
mod connection;
mod daemon;
mod delegation;
mod files;
mod git;
mod git_actions;
mod github;
mod goal;
mod guidance;
mod handoff;
mod head;
mod jsonrpc;
mod limits;
mod linear;
mod machines;
mod naming;
mod projects;
mod pull_requests;
mod remembered;
mod schedules;
mod scratch;
mod search;
mod service;
mod setup;
mod skills;
mod socket;
mod store;
mod subagents;
mod sync;
mod tailscale;
mod terminal;
mod test_agent;
mod thread;
mod tools;
mod viewer;
mod watch;
mod writer;

pub use accounts::{LaunchSetup, Provider, ProviderParts, Setup};
pub use agent::{
    Agent, Background, Commander, CommandsFuture, Constructor, Conversation, EndedFuture, Fork, FromUser, ItemInput,
    ListFuture, Lister, NotRewound, OpenItem, RewindFuture, Turn, TurnFailed, TurnFuture, TurnStart, WakeFuture,
    end_on_panics_outside_agents,
};
pub use agents::Agents;
pub use antigravity::{Antigravity, AntigravityAgent};
pub use attachments::Attached;
pub use child::Adapter;
pub use claude::{Claude, ClaudeAgent, adapter as claude_adapter, takes_up as claude_takes_up};
pub use codex::{Codex, CodexAgent};
pub use git::Git;
pub use git::SETTINGS as GIT_SETTINGS;
pub use machines::{ListenAddress, listen_addresses};
pub use service::{COMMAND as SERVICE_COMMAND, LOGIN, command as service, take_login_environment};
pub use socket::LocalSocket;
pub use store::{Store, VERSION as THREAD_VERSION, read_thread};
pub use terminal::Terminals;
pub use test_agent::{REPLY, TestAgent};
pub use tools::{Bridge, MODE as TOOLS_MODE, Tools, bridge};
pub use writer::{WriteFn, WriteFuture, WriteInput, claude as claude_writer, codex as codex_writer};

use daemon::Daemon;
use std::convert::Infallible;
use std::io;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};

/// Runs until the future is dropped, which closes the socket. Other machines may reach it while the user's setting lets
/// them, or, until he has set it, while `listen` names any place; a port of 0 is one the system picks, and an empty
/// `listen` means this machine's Tailscale address. The error is the failure to list the stored threads. Must be polled
/// inside a multi-threaded Tokio runtime.
pub async fn serve(
    socket: LocalSocket,
    store: Store,
    agents: Agents,
    git: Git,
    terminals: Terminals,
    listen: Vec<ListenAddress>,
) -> io::Result<Infallible> {
    let daemon = Arc::new(Daemon::open(store, agents, git, terminals)?);
    daemon.set_up_again();
    // Dropped with the future, which stops the scheduled tasks from running.
    let mut scheduling = tokio::task::JoinSet::new();
    scheduling.spawn(schedules::keep(daemon.clone()));
    // Dropped with the future, which stops the listening and the exchanges with the other members of the group.
    let mut listening = tokio::task::JoinSet::new();
    // Held here, so that waiting for a link never ends for want of a listener.
    let (linked, mut links) = tokio::sync::mpsc::unbounded_channel();
    listening.spawn(daemon.machines.keep_listening(listen, linked.clone()));
    listening.spawn(daemon.machines.keep_exchanging());
    let mut watching = tokio::task::JoinSet::new();
    watching.spawn(watch::run(daemon.clone()));
    watching.spawn(sync::run(daemon.clone()));
    watching.spawn(limits::run(daemon.clone()));
    if let Some(heard) = daemon.take_subagents() {
        watching.spawn(subagents::run(daemon.clone(), heard));
    }
    loop {
        tokio::select! {
            accepted = socket.accept() => match accepted {
                Ok(stream) => client(stream, &daemon, false),
                Err(error) => {
                    eprintln!("lithiumd: accepting a client failed: {error}");
                    // Such failures, like running out of file descriptors, last a while; do not spin on them.
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            },
            Some(stream) = links.recv() => client(stream, &daemon, true),
        }
    }
}

fn client(stream: impl AsyncRead + AsyncWrite + Send + 'static, daemon: &Arc<Daemon>, linked: bool) {
    let daemon = daemon.clone();
    tokio::spawn(async move {
        let served = if linked {
            connection::serve_linked(stream, &daemon).await
        } else {
            connection::serve(stream, &daemon).await
        };
        if let Err(error) = served {
            eprintln!("lithiumd: a client connection failed: {error}");
        }
    });
}

#[cfg(test)]
pub(crate) mod test_support {
    use crate::agents::Agents;
    use crate::daemon::Daemon;
    use crate::git::Git;
    use crate::store::Store;
    use crate::store::tests::TestDirectory;
    use crate::terminal::Terminals;
    use crate::test_agent::TestAgent;
    use std::ffi::OsStr;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::sync::Arc;

    pub(crate) fn write_executable(path: &Path, script: &str) {
        std::fs::write(path, script).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    pub(crate) fn git_with_bin(bin: &Path) -> Git {
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        Git::with_settings("/dev/null").with_variables(&[("PATH", OsStr::new(&path))])
    }

    pub(crate) fn no_terminals() -> Terminals {
        Terminals::with_shell(["/bin/false"])
    }

    pub(crate) fn open_test_daemon(directory: &TestDirectory, agents: Agents, git: Git) -> Arc<Daemon> {
        let store = Store::open(&directory.0).unwrap();
        Arc::new(Daemon::open(store, agents, git, no_terminals()).unwrap())
    }

    pub(crate) fn default_agents() -> Agents {
        Agents::new().register("test", |_, _| Box::new(TestAgent::default()))
    }
}
