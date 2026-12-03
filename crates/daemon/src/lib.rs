//! The Lithium daemon. It serves threads to clients over a local socket, speaking `lithium-protocol`, and
//! answers each thread's messages through an [`Agent`].
//!
//! A client starts a thread by naming one of the [`Agents`] the daemon was given and a folder for it to work in, or a
//! folder whose repository the daemon makes a new worktree of for it, with the user's own [`Git`]. A thread shows
//! where its folder stands in Git as Git last said.
//! Every change to a thread goes through the thread's record, which applies it, appends it to the thread's file in
//! the [`Store`], and hands it to each connected client in the same step, so a daemon that stops comes back with
//! every thread. Agents report their turns through a [`Turn`], so the daemon handles every agent the same way and
//! never asks which one it holds.

mod account;
mod accounts;
mod agent;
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
mod guidance;
mod head;
mod jsonrpc;
mod limits;
mod linear;
mod machines;
mod naming;
mod projects;
mod remembered;
mod schedules;
mod scratch;
mod search;
mod service;
mod settle;
mod socket;
mod store;
mod subagents;
mod sync;
mod tailscale;
mod terminal;
mod test_agent;
mod thread;
mod tools;
mod watch;
mod writer;

pub use accounts::{Launching, Provided, Provider, Setup};
pub use agent::{
    Agent, Background, Commander, CommandsFuture, Constructor, EndedFuture, FromUser, Given, ListFuture, Lister,
    NotRewound, OpenItem, RewindFuture, Start, Turn, TurnFailed, TurnFuture, WakeFuture,
};
pub use antigravity::{Antigravity, AntigravityAgent};
pub use attachments::Attached;
pub use child::Adapter;
pub use claude::{Claude, ClaudeAgent, adapter as claude_adapter, takes_up as claude_takes_up};
pub use codex::{Codex, CodexAgent};
pub use daemon::Agents;
pub use git::Git;
pub use git::SETTINGS as GIT_SETTINGS;
pub use machines::{Listen, listen_addresses};
pub use service::{COMMAND as SERVICE_COMMAND, LOGIN, command as service, take_login_environment};
pub use socket::LocalSocket;
pub use store::{Store, VERSION as THREAD_VERSION, read_thread};
pub use terminal::Terminals;
pub use test_agent::{REPLY, TestAgent};
pub use tools::{Bridge, MODE as TOOLS_MODE, Tools, bridge};
pub use writer::{Write, WriteFuture, Writing, claude as claude_writer, codex as codex_writer};

use daemon::Daemon;
use std::convert::Infallible;
use std::io;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};

/// Serves every thread in `store` whose agent is among `agents`, and every thread clients start on them, to each
/// client that connects to `socket`, until the future is dropped, which closes the socket. It learns where each
/// thread's folder stands, and makes worktrees, with `git`, and opens a thread's terminal with `terminals`. Other
/// machines pair with it, link to it, and exchange rosters with it, while the user's setting of how they reach it lets
/// them, or, until the user has set it, while `listen` names any place: at each place in `listen`, a port of 0 being
/// one the system picks, or, where it names none, at this machine's Tailscale address. It listens no longer than the
/// future runs, and each link a member of its group makes is served as a client is. It exchanges rosters with every
/// member as it starts, and then as the group's documentation says, for as long as the future runs. The error is the failure to list the stored threads. Must be
/// polled inside a multi-threaded Tokio runtime.
pub async fn serve(
    socket: LocalSocket,
    store: Store,
    agents: Agents,
    git: Git,
    terminals: Terminals,
    listen: Vec<Listen>,
) -> io::Result<Infallible> {
    let daemon = Arc::new(Daemon::open(store, agents, git, terminals)?);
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

/// Serves the client at the other end of `stream`, which came over a link if `linked`, on a task of its own.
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
