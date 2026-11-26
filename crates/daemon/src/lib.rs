//! The Null Code daemon. It serves threads to clients over a local socket, speaking `nullcode-protocol`, and
//! answers each thread's messages through an [`Agent`].
//!
//! A client starts a thread by naming one of the [`Agents`] the daemon was given and a folder for it to work in.
//! Every change to a thread goes through the thread's record, which applies it and hands it to each connected
//! client in the same step. Agents report their turns through a [`Turn`], so the daemon handles every agent the
//! same way and never asks which one it holds.

mod agent;
mod claude;
mod connection;
mod daemon;
mod socket;
mod test_agent;
mod thread;

pub use agent::{Agent, Constructor, OpenItem, Turn, TurnFailed, TurnFuture};
pub use claude::{Adapter, Claude, ClaudeAgent};
pub use daemon::Agents;
pub use socket::LocalSocket;
pub use test_agent::{REPLY, TestAgent};

use daemon::Daemon;
use std::convert::Infallible;
use std::sync::Arc;

/// Serves threads on `agents` to every client that connects to `socket`, until the future is dropped, which
/// closes the socket. Must be polled inside a multi-threaded Tokio runtime.
pub async fn serve(socket: LocalSocket, agents: Agents) -> Infallible {
    let daemon = Arc::new(Daemon::new(agents));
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
