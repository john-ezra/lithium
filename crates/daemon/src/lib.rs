//! The Null Code daemon. It serves threads to clients over a local socket, speaking `nullcode-protocol`, and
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
mod agent;
mod antigravity;
mod child;
mod claude;
mod codex;
mod connection;
mod daemon;
mod git;
mod head;
mod jsonrpc;
mod machines;
mod socket;
mod store;
mod terminal;
mod test_agent;
mod thread;
mod tools;

pub use agent::{
    Agent, Constructor, EndedFuture, FromUser, ListFuture, Lister, OpenItem, Start, Turn, TurnFailed, TurnFuture,
    WakeFuture,
};
pub use antigravity::{Antigravity, AntigravityAgent};
pub use child::Adapter;
pub use claude::{ADAPTER as CLAUDE_ADAPTER, Claude, ClaudeAgent, takes_up as claude_takes_up};
pub use codex::{Codex, CodexAgent};
pub use daemon::Agents;
pub use git::Git;
pub use git::SETTINGS as GIT_SETTINGS;
pub use socket::LocalSocket;
pub use store::{Store, VERSION as THREAD_VERSION, read_thread, state_directory};
pub use terminal::Terminals;
pub use test_agent::{REPLY, TestAgent};
pub use tools::{Bridge, MODE as TOOLS_MODE, Tools, bridge};

use daemon::Daemon;
use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;

/// Serves every thread in `store` whose agent is among `agents`, and every thread clients start on them, to each
/// client that connects to `socket`, until the future is dropped, which closes the socket. It learns where each
/// thread's folder stands, and makes worktrees, with `git`, and opens a thread's terminal with `terminals`. Other
/// machines pair with it at each address in `listen`, at which it listens for as long, a port of 0 being one the
/// system picks. The error is the failure to list the stored threads. Must be polled inside a multi-threaded Tokio
/// runtime.
pub async fn serve(
    socket: LocalSocket,
    store: Store,
    agents: Agents,
    git: Git,
    terminals: Terminals,
    listen: Vec<SocketAddr>,
) -> io::Result<Infallible> {
    let daemon = Arc::new(Daemon::open(store, agents, git, terminals)?);
    // Dropped with the future, which stops the listening.
    let mut listening = tokio::task::JoinSet::new();
    for address in listen {
        listening.spawn(daemon.machines.clone().listen(address));
    }
    loop {
        match socket.accept().await {
            Ok(stream) => {
                let daemon = daemon.clone();
                tokio::spawn(async move {
                    if let Err(error) = connection::serve(stream, &daemon).await {
                        eprintln!("nullcoded: a client connection failed: {error}");
                    }
                });
            }
            Err(error) => {
                eprintln!("nullcoded: accepting a client failed: {error}");
                // Such failures, like running out of file descriptors, last a while; do not spin on them.
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}
